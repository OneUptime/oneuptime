//! The checks of the optics in the ports of a device, on the record that `snmp_transceivers` keeps
//! of each. They name the port, what was plugged into it and the limit it is past
//! (`SnmpTransceiverCriteria.ts`).

use super::{extra_check_on, interface_matches_scope, number_of};
use crate::criteria::filter_type;
use crate::snmp_transceivers::{
    faults_of, is_confirmed_missing, is_present, lost_light, missing_polls, readings_of, text_of,
    CrossedLimit, LostLight, OpticReading, ReadingKind, RX_POWER, RX_POWER_HISTORY_DAYS,
};
use ou_config::js;
use ou_kubernetes::js_builtins::to_fixed;
use serde_json::{Map, Value};

type Optic = Map<String, Value>;

/// The most optics a text names before it counts the rest.
const MOST_NAMED: usize = 5;
/// What a port reads that gets no light at all.
const NO_LIGHT_DBM: f64 = -40.0;

/// Why a filter on the optics of a device is met. It is not judged at all when the poll did not
/// read them, or when it names none of them.
pub(super) fn judge_optics(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    let options = filter.get("snmpMonitorOptions");
    let option = |name: &str| options?.get(name)?.as_str();
    let scope = option("interfaceName");
    let optics = snmp?.get("transceivers")?.as_array()?;
    let optics: Vec<&Optic> = optics
        .iter()
        .filter(|optic| interface_matches_scope(optic, scope))
        .filter_map(Value::as_object)
        .collect();
    if optics.is_empty() {
        return None;
    }
    match check_on {
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED => judge_missing(&optics, ft),
        extra_check_on::SNMP_TRANSCEIVER_ALARM => judge_past_limits(&optics, ft, true),
        extra_check_on::SNMP_TRANSCEIVER_WARNING => judge_past_limits(&optics, ft, false),
        extra_check_on::SNMP_TRANSCEIVER_READING => {
            let kind = ReadingKind::of_key(option("transceiverReading")?)?;
            judge_reading(&optics, kind, ft, threshold_of(threshold)?)
        }
        extra_check_on::SNMP_TRANSCEIVER_RX_DROP => {
            judge_lost_light(&optics, ft, threshold_of(threshold)?)
        }
        _ => None,
    }
}

/// A threshold is a decimal, such as -14.4 dBm.
fn threshold_of(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    let is_blank = value.as_str().is_some_and(|text| js::trim(text).is_empty());
    Some(number_of(value)).filter(|number| number.is_finite() && !is_blank)
}

/// "Te1/1/1 (Uplink to core)".
fn port_of(optic: &Optic) -> String {
    let name = match text_of(optic, "interfaceName") {
        Some(name) => name.to_string(),
        None => {
            let index = optic.get("interfaceIndex").map(js::value_to_string);
            format!("interface {}", index.unwrap_or_default())
        }
    };
    match text_of(optic, "interfaceAlias") {
        Some(alias) if alias != name => format!("{name} ({alias})"),
        _ => name,
    }
}

fn judge_missing(optics: &[&Optic], ft: &str) -> Option<String> {
    let missing = optics.iter().filter(|optic| is_confirmed_missing(optic));
    let missing: Vec<&Optic> = missing.copied().collect();
    match (ft, missing.as_slice(), optics) {
        (filter_type::TRUE, [optic], _) => Some(missing_in_words(optic)),
        (filter_type::TRUE, [_, ..], _) => {
            let named = missing.iter().take(MOST_NAMED).map(|optic| port_of(optic));
            let mut named = named.collect::<Vec<String>>().join(", ");
            if missing.len() > MOST_NAMED {
                named.push_str(&format!(" and {} more", missing.len() - MOST_NAMED));
            }
            Some(format!(
                "{} transceivers are no longer detected while their ports are enabled: {named}. \
                 The device still answers SNMP.",
                missing.len()
            ))
        }
        (filter_type::FALSE, [], [optic]) => Some(format!(
            "The transceiver in {} is detected.",
            port_of(optic)
        )),
        (filter_type::FALSE, [], _) => Some(format!(
            "Every transceiver in scope is detected ({}).",
            optics.len()
        )),
        _ => None,
    }
}

fn missing_in_words(optic: &Optic) -> String {
    let text = |field: &str| text_of(optic, field);
    let product = [text("vendor"), text("partNumber").or_else(|| text("type"))];
    let product = product
        .into_iter()
        .flatten()
        .collect::<Vec<&str>>()
        .join(" ");
    let serial = text("serialNumber").map(|number| format!("serial {number}"));
    let known = [Some(product).filter(|product| !product.is_empty()), serial];
    let known = known.into_iter().flatten().collect::<Vec<String>>();
    let was = match known.as_slice() {
        [] => String::new(),
        known => format!(": it was {}", known.join(", ")),
    };
    let since = text("missingSince").map(|at| format!(" (since {at})"));
    let last_seen = text("lastSeenAt").map(|at| format!(", last seen {at}"));
    format!(
        "Transceiver no longer detected in {}{was}. Missing for {} polls{}{}. The port is enabled \
         and the device still answers SNMP.",
        port_of(optic),
        missing_polls(optic),
        since.unwrap_or_default(),
        last_seen.unwrap_or_default(),
    )
}

/// How healthy an optic is, when it is in a port in use and has limits to judge it by.
fn judged_health(optic: &Optic) -> Option<&'static str> {
    let health = text_of(optic, "health").filter(|_| is_present(optic))?;
    let judged = ["healthy", "warning", "alarm"];
    judged
        .into_iter()
        .find(|known| health.trim().eq_ignore_ascii_case(known))
}

/// Past a limit that its switch reports: one for alarms, or any.
fn judge_past_limits(optics: &[&Optic], ft: &str, alarms_only: bool) -> Option<String> {
    let judged = optics
        .iter()
        .filter_map(|optic| Some((*optic, judged_health(optic)?)));
    let judged: Vec<(&Optic, &str)> = judged.collect();
    if judged.is_empty() {
        return None;
    }
    let past = judged.iter().filter(|(_, health)| match *health {
        "alarm" => true,
        "warning" => !alarms_only,
        _ => false,
    });
    let past: Vec<&(&Optic, &str)> = past.collect();
    if past.is_empty() {
        return (ft == filter_type::FALSE).then(|| {
            format!(
                "Every transceiver in scope is within its {} thresholds ({}).",
                if alarms_only { "alarm" } else { "warning" },
                judged.len()
            )
        });
    }
    if ft != filter_type::TRUE {
        return None;
    }
    let named = past.iter().take(MOST_NAMED).map(|(optic, health)| {
        let article = if *health == "alarm" { "an" } else { "a" };
        let problems = problems_of(optic).join("; ");
        format!(
            "{} transceiver past {article} {health} threshold: {problems}.",
            port_of(optic)
        )
    });
    let mut said: Vec<String> = named.collect();
    if past.len() > MOST_NAMED {
        said.push(format!("And {} more.", past.len() - MOST_NAMED));
    }
    Some(said.join(" "))
}

/// What is wrong with an optic, the worst first.
fn problems_of(optic: &Optic) -> Vec<String> {
    let mut past: Vec<(OpticReading<'_>, CrossedLimit)> = readings_of(optic)
        .filter_map(|reading| reading.crossed.map(|limit| (reading, limit)))
        .collect();
    past.sort_by_key(|(_, limit)| !limit.is_alarm);
    let faults = faults_of(optic).map(|(_, words)| words.to_string());
    let past = past
        .iter()
        .map(|(reading, limit)| past_in_words(reading, *limit));
    faults.chain(past).collect()
}

/// "RX Power -18.90 dBm on lane 2 is below the low alarm threshold of -16.40 dBm".
fn past_in_words(reading: &OpticReading<'_>, crossed: CrossedLimit) -> String {
    let (direction, side) = if crossed.is_high {
        ("above", "high")
    } else {
        ("below", "low")
    };
    let severity = if crossed.is_alarm { "alarm" } else { "warning" };
    format!(
        "{} {}{} is {direction} the {side} {severity} threshold of {}",
        reading.kind.title,
        value_in_words(reading.kind, reading.value),
        lane_in_words(reading),
        value_in_words(reading.kind, crossed.limit),
    )
}

fn value_in_words(kind: &ReadingKind, value: f64) -> String {
    let is_dark = kind.unit == RX_POWER.unit && value <= NO_LIGHT_DBM;
    format!(
        "{}\u{a0}{}{}",
        to_fixed(value, kind.decimals),
        kind.unit,
        if is_dark { " (no light)" } else { "" }
    )
}

fn lane_in_words(reading: &OpticReading<'_>) -> String {
    let lane = reading.lane.map(js::value_to_string);
    lane.map(|lane| format!(" on lane {lane}"))
        .unwrap_or_default()
}

/// The optics that are in a port in use.
fn in_use<'a>(optics: &'a [&'a Optic]) -> impl Iterator<Item = &'a Optic> + 'a {
    let is_disabled = |optic: &Optic| {
        text_of(optic, "health")
            .is_some_and(|health| health.trim().eq_ignore_ascii_case("portDisabled"))
    };
    let optics = optics.iter().copied();
    optics.filter(move |optic| is_present(optic) && !is_disabled(optic))
}

/// What a value is to the threshold of a filter, when that is what the filter asks for.
fn relation(value: f64, ft: &str, threshold: f64) -> Option<&'static str> {
    let (is_met, relation) = match ft {
        filter_type::GREATER_THAN => (value > threshold, "greater than"),
        filter_type::GREATER_THAN_OR_EQUAL_TO => (value >= threshold, "greater than or equal to"),
        filter_type::LESS_THAN => (value < threshold, "less than"),
        filter_type::LESS_THAN_OR_EQUAL_TO => (value <= threshold, "less than or equal to"),
        filter_type::EQUAL_TO => (value == threshold, "equal to"),
        filter_type::NOT_EQUAL_TO => (value != threshold, "not equal to"),
        _ => return None,
    };
    is_met.then_some(relation)
}

/// Of all that meet a filter the one furthest past its threshold, and the first of equal ones:
/// the lowest when the filter asks for less, else the highest.
fn furthest<'a, T>(met: &'a [T], ft: &str, value: impl Fn(&T) -> f64) -> Option<&'a T> {
    let asks_for_less = matches!(
        ft,
        filter_type::LESS_THAN | filter_type::LESS_THAN_OR_EQUAL_TO
    );
    met.iter().reduce(|furthest, one| {
        let (value, known) = (value(one), value(furthest));
        let is_further = if asks_for_less {
            value < known
        } else {
            value > known
        };
        if is_further {
            one
        } else {
            furthest
        }
    })
}

fn judge_reading(
    optics: &[&Optic],
    kind: &ReadingKind,
    ft: &str,
    threshold: f64,
) -> Option<String> {
    let readings = in_use(optics)
        .flat_map(|optic| readings_of(optic).map(move |reading| (optic, reading)))
        .filter(|(_, reading)| {
            reading.kind == kind && relation(reading.value, ft, threshold).is_some()
        });
    let met: Vec<(&Optic, OpticReading<'_>)> = readings.collect();
    let (optic, reading) = furthest(&met, ft, |(_, reading)| reading.value)?;
    let all = match met.len() {
        1 => String::new(),
        count => format!(" ({count} readings in scope match)"),
    };
    Some(format!(
        "{} transceiver {} is {}{}, which is {} {}{all}.",
        port_of(optic),
        kind.title,
        value_in_words(kind, reading.value),
        lane_in_words(reading),
        relation(reading.value, ft, threshold)?,
        js::number_to_string(threshold),
    ))
}

fn judge_lost_light(optics: &[&Optic], ft: &str, threshold: f64) -> Option<String> {
    let met: Vec<(&Optic, LostLight)> = in_use(optics)
        .filter_map(|optic| Some((optic, lost_light(optic)?)))
        .filter(|(_, light)| relation(light.drop_db, ft, threshold).is_some())
        .collect();
    let (optic, light) = furthest(&met, ft, |(_, light)| light.drop_db)?;
    let all = match met.len() {
        1 => String::new(),
        count => format!(" {count} transceivers in scope match."),
    };
    Some(format!(
        "{} RX power {} is {} dB {} its best daily average of the last {RX_POWER_HISTORY_DAYS} \
         days ({} on {}).{all}",
        port_of(optic),
        value_in_words(&RX_POWER, light.now_dbm),
        to_fixed(light.drop_db.abs(), 2),
        if light.drop_db < 0.0 {
            "above"
        } else {
            "below"
        },
        value_in_words(&RX_POWER, light.best_dbm),
        light.best_day,
    ))
}
