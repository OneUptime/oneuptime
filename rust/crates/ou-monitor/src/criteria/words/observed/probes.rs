//! Which probes of a Probe Status monitor are connected, and which are behind.

use super::*;
use crate::criteria::words::numbers::counted;

/// What a probe is behind on, as a check keeps it: its monitors' checks are the other thing.
const DEVICE_POLLS: &str = "devicePolls";
const MONITOR_CHECKS: &str = "monitorChecks";

pub(super) fn observed(judged: Judged<'_>) -> Option<EvaluationText> {
    let connected = judged.number("/connectedProbeCount")?;
    let disconnected = judged.number("/disconnectedProbeCount")?;
    let probes = probes_of(judged.response);
    let (count, state, names) = match judged.check_on() {
        extra_check_on::CONNECTED_PROBES => (connected, "connected", names(&probes, is_connected)),
        extra_check_on::PROBES_BEHIND => {
            let names = names(&probes, is_behind);
            let count = judged
                .number("/behindProbeCount")
                .unwrap_or(names.len() as f64);
            (count, "behind", names)
        }
        _ => {
            let names = names(&probes, |probe| !is_connected(probe));
            (disconnected, "disconnected", names)
        }
    };
    let all = counted(connected + disconnected, "probe", "probes");
    let count = ou_config::js::number_to_string(count);
    // After a colon: names of probes often have parentheses of their own.
    let names = match names.join(", ") {
        names if names.is_empty() => names,
        names => format!(": {names}"),
    };
    Some(format!("{count} of {all} {state}{names}.").into())
}

/// How the probes of a monitor are doing, in a sentence that names those that are not well
/// (`ProbeStatusMonitorUtil.describe`): "1 of 3 probes is disconnected: Ohio." `None` for a check
/// that did not count them.
pub(in crate::criteria) fn described(response: &Value) -> Option<String> {
    let count = |field: &str| response.get(field).and_then(Value::as_f64);
    let disconnected = count("disconnectedProbeCount")?;
    let total = count("connectedProbeCount")? + disconnected;
    let probes = probes_of(response);
    let behind: Vec<&Value> = probes
        .iter()
        .copied()
        .filter(|probe| is_behind(probe))
        .collect();
    let all_names = |probes: &[&Value]| names(probes, |_| true).join(", ");
    let are = |count: f64| if count == 1.0 { "is" } else { "are" };
    let (total_text, disconnected_text) = (js_number(total), js_number(disconnected));
    Some(if total == 0.0 {
        "This monitor watches no probe that still exists.".to_string()
    } else if disconnected > 0.0 {
        let gone = names(&probes, |probe| !is_connected(probe)).join(", ");
        if total == 1.0 {
            format!("{gone} is disconnected.")
        } else {
            let are = are(disconnected);
            format!("{disconnected_text} of {total_text} probes {are} disconnected: {gone}.")
        }
    } else if let Some(first) = behind.first() {
        let names = all_names(&behind);
        if total == 1.0 {
            format!("{names} is connected, but behind: {}.", behind_work(first))
        } else {
            let count = behind.len();
            let are = are(count as f64);
            format!("All {total_text} probes are connected; {count} {are} behind: {names}.")
        }
    } else if total == 1.0 {
        format!("{} is connected.", all_names(&probes))
    } else {
        format!("All {total_text} probes are connected.")
    })
}

fn behind_work(probe: &Value) -> &'static str {
    let work = probe.get("behindOn").and_then(Value::as_array);
    let work: Vec<&str> = work
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let is_on_monitors = work.is_empty() || work.contains(&MONITOR_CHECKS);
    match (is_on_monitors, work.contains(&DEVICE_POLLS)) {
        (true, true) => "its monitors and network devices are checked less often than set",
        (false, true) => "its network devices are polled less often than set",
        _ => "its monitors are checked less often than set",
    }
}

fn probes_of(response: &Value) -> Vec<&Value> {
    let probes = response.get("probes").and_then(Value::as_array);
    probes.into_iter().flatten().collect()
}

fn names<'a>(probes: &[&'a Value], is_one: impl Fn(&Value) -> bool) -> Vec<&'a str> {
    let probes = probes.iter().copied().filter(|probe| is_one(probe));
    probes
        .map(|probe| {
            let name = probe.get("probeName").and_then(Value::as_str);
            name.unwrap_or("Probe")
        })
        .collect()
}

fn is_connected(probe: &Value) -> bool {
    truthy(probe.get("isConnected"))
}

fn is_behind(probe: &Value) -> bool {
    is_connected(probe) && truthy(probe.get("isBehind"))
}
