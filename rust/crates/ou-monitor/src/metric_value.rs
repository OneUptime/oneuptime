//! How the value of a metric is written for people (`MetricValueFormatter.ts`,
//! `ValueFormatter.ts`): "1.07 GB" for 1073741824 bytes, "25.34%" for a share of 0.2534, "1.02
//! hours" for 3661 seconds. Only a unit that has larger and smaller ones may change a number's
//! digits: 1234567 cores stay "1234567 cores", as 1500 restarts are not "1.5K".
//!
//! A figure and its unit are held together by a no-break space, so no line ends between them.

use crate::criteria::js_number;
use crate::metric_eval::scale_of_unit;
use ou_sandbox::js::builtins::{format_number_precision, format_number_to_fixed};

const NO_BREAK_SPACE: char = '\u{00A0}';

/// From which size on a value is written in a unit, and how much of the value's own unit that is.
struct Step {
    from: f64,
    unit: &'static str,
    divisor: f64,
}

const fn step(from: f64, unit: &'static str, divisor: f64) -> Step {
    Step {
        from,
        unit,
        divisor,
    }
}

const BYTES: &[Step] = &[
    step(1e15, "PB", 1e15),
    step(1e12, "TB", 1e12),
    step(1e9, "GB", 1e9),
    step(1e6, "MB", 1e6),
    step(1e3, "KB", 1e3),
    step(0.0, "B", 1.0),
];

const SECONDS: &[Step] = &[
    step(86_400.0, "days", 86_400.0),
    step(3_600.0, "hours", 3_600.0),
    step(60.0, "min", 60.0),
    step(1.0, "sec", 1.0),
    step(0.001, "ms", 0.001),
    step(0.000_001, "µs", 0.000_001),
    step(0.0, "ns", 0.000_000_001),
];

const MILLISECONDS: &[Step] = &[
    step(86_400_000.0, "days", 86_400_000.0),
    step(3_600_000.0, "hours", 3_600_000.0),
    step(60_000.0, "min", 60_000.0),
    step(1_000.0, "sec", 1_000.0),
    step(1.0, "ms", 1.0),
    step(0.001, "µs", 0.001),
    step(0.0, "ns", 0.000_001),
];

const MICROSECONDS: &[Step] = &[
    step(1e6, "sec", 1e6),
    step(1e3, "ms", 1e3),
    step(1.0, "µs", 1.0),
    step(0.0, "ns", 0.001),
];

const NANOSECONDS: &[Step] = &[
    step(1e9, "sec", 1e9),
    step(1e6, "ms", 1e6),
    step(1e3, "µs", 1e3),
    step(0.0, "ns", 1.0),
];

/// The larger and smaller units of a unit, when it has any.
fn steps_of(unit: &str) -> Option<&'static [Step]> {
    match unit.trim().to_lowercase().as_str() {
        "bytes" | "byte" | "by" | "b" => Some(BYTES),
        "seconds" | "second" | "sec" | "s" => Some(SECONDS),
        "milliseconds" | "millisecond" | "ms" => Some(MILLISECONDS),
        "microseconds" | "microsecond" | "us" | "µs" => Some(MICROSECONDS),
        "nanoseconds" | "nanosecond" | "ns" => Some(NANOSECONDS),
        _ => None,
    }
}

/// `value`, a metric's in `unit`, as people read it. `metric_name` tells a share, which is
/// written in percent, from a plain number; a formula has none.
pub(crate) fn metric_value_text(
    value: f64,
    unit: Option<&str>,
    metric_name: Option<&str>,
) -> String {
    let unit = known_unit(unit);
    if !value.is_finite() || !is_shown(unit, metric_name) {
        return plain_number(value);
    }
    if unit == "1" {
        return percent_text(value * 100.0);
    }
    if is_percent(unit) {
        return percent_text(value);
    }
    let scaled = (!is_moment(metric_name))
        .then(|| in_scaled_unit(value, unit))
        .flatten();
    if let Some((value, steps, per)) = scaled {
        let (figure, unit) = scaled_figure(value, steps);
        let per = per.map(|per| format!("/{per}")).unwrap_or_default();
        return format!("{figure}{NO_BREAK_SPACE}{unit}{per}");
    }
    format!("{}{NO_BREAK_SPACE}{}", plain_number(value), symbol(unit))
}

/// The name of a unit: `Bytes` for `By`, `Bytes per Second` for `By/s`. `None` for one that
/// names no dimension.
pub(crate) fn unit_text(unit: Option<&str>, metric_name: Option<&str>) -> Option<String> {
    let unit = known_unit(unit);
    if !is_shown(unit, metric_name) {
        return None;
    }
    if unit == "1" || is_percent(unit) {
        return Some("Percent".to_string());
    }
    let name =
        |unit: &str| names_of(unit).map_or_else(|| unit.to_string(), |(name, _)| name.into());
    let Some((of, per)) = unit.split_once('/') else {
        return Some(name(unit));
    };
    let per: Vec<String> = per
        .split('/')
        .map(|part| {
            let name = name(part);
            name.strip_suffix('s')
                .map(ToString::to_string)
                .unwrap_or(name)
        })
        .collect();
    let per = per.join(" per ");
    if of.trim().is_empty() || of.trim() == "1" {
        return Some(format!("per {per}"));
    }
    Some(format!("{} per {per}", name(of)))
}

fn is_shown(unit: &str, metric_name: Option<&str>) -> bool {
    match unit {
        "" => false,
        "1" => metric_name.is_some_and(is_share),
        unit => annotation(unit).is_none(),
    }
}

/// A unit as the rest of this file reads it: "{KiBy/s}" without its braces, since that is a unit
/// and not the name of what is counted, and the words the catalogues and the clouds have for "no
/// unit" and "a share" as an empty one and "1".
fn known_unit(unit: Option<&str>) -> &str {
    let unit = unit.unwrap_or_default().trim();
    let unit = annotation(unit)
        .map(str::trim)
        .filter(|inner| in_scaled_unit(1.0, inner).is_some())
        .unwrap_or(unit);
    match unit.to_lowercase().as_str() {
        "count" | "counts" | "none" | "unspecified" => "",
        "ratio" | "fraction" => "1",
        _ => unit,
    }
}

/// What stands in the braces of a unit that is nothing else: "restarts" of "{restarts}".
fn annotation(unit: &str) -> Option<&str> {
    unit.strip_prefix('{')?
        .strip_suffix('}')
        .filter(|inner| !inner.contains(['{', '}']))
}

fn is_percent(unit: &str) -> bool {
    ["%", "percent", "percentage", "pct"].contains(&unit.to_lowercase().as_str())
}

/// Whether the values of a metric in the unit "1" are shares from 0 to 1
/// (`ValueFormatter.isFractionMetric`), as its name says.
fn is_share(metric_name: &str) -> bool {
    let name = metric_name.trim().to_ascii_lowercase();
    // The kubelet calls a number of cores a utilization; Redis' fragmentation and an array's
    // data reduction are ratios such as 1.5 and 4.2.
    if ["k8s.node.cpu.utilization", "k8s.pod.cpu.utilization"].contains(&name.as_str())
        || name.ends_with("fragmentation_ratio")
        || name.ends_with("data_reduction_ratio")
    {
        return false;
    }
    is_xcp_ng_share(&name)
        || name.rsplit_once(['.', '_']).is_some_and(|(_, last)| {
            ["utilization", "ratio", "fraction", "percent", "percentage"].contains(&last)
        })
}

/// The shares of time that Xen Orchestra's exporter does not name as such.
fn is_xcp_ng_share(name: &str) -> bool {
    let Some(name) = name.strip_prefix("xcp_") else {
        return false;
    };
    let is_run_state = |state: &str| {
        !state.is_empty() && state.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    };
    [
        "host_cpu_average",
        "host_cpu_core_usage",
        "vm_cpu_usage",
        "vm_cpu_core_usage",
        "host_disk_iowait",
        "vm_disk_iowait",
    ]
    .contains(&name)
        || name.strip_prefix("vm_runstate_").is_some_and(is_run_state)
}

/// Whether a metric's seconds are a moment ("pve_replication_last_sync_timestamp_seconds") and
/// no length of time: 1750000000 of them are not 55 years.
fn is_moment(metric_name: Option<&str>) -> bool {
    let name = metric_name.unwrap_or_default().trim().to_ascii_lowercase();
    let name = [".seconds", "_seconds", ".second", "_second"]
        .iter()
        .find_map(|unit| name.strip_suffix(unit))
        .unwrap_or(&name);
    let last = name.rsplit(['.', '_']).next();
    matches!(last, Some("timestamp" | "timestamps"))
}

/// A value in a unit that has larger and smaller ones: the value, those units, and what follows
/// the slash of a rate. "2500 GB" is one in bytes, "1500000 By/s" one in bytes a second.
fn in_scaled_unit<'a>(
    value: f64,
    unit: &'a str,
) -> Option<(f64, &'static [Step], Option<&'a str>)> {
    if let Some(steps) = steps_of(unit) {
        return Some((value, steps, None));
    }
    if let Some((counted, per)) = unit.split_once('/') {
        let per = Some(per.trim()).filter(|per| !per.is_empty())?;
        let (value, steps, _) = in_scaled_unit(value, counted.trim())?;
        return Some((value, steps, Some(per)));
    }
    let (base, factor) = scale_of_unit(unit)?;
    Some((value * factor, steps_of(base)?, None))
}

/// The figure and the unit of a value that is written in the largest unit it fills.
fn scaled_figure(value: f64, steps: &'static [Step]) -> (String, &'static str) {
    let size = value.abs();
    let fits = |step: &&Step| {
        // Nothing of a unit is in that unit, not in its smallest one.
        if size == 0.0 {
            step.divisor == 1.0
        } else {
            size >= step.from
        }
    };
    steps
        .iter()
        .find(fits)
        .or(steps.last())
        .map(|step| (short_figure(value / step.divisor), step.unit))
        .unwrap_or_default()
}

/// A figure of about three digits: 1.07, 23.4, 537. Two from the first that is not 0 below 1.
fn short_figure(value: f64) -> String {
    let rounded = |scale: f64| js_number(js_round(value * scale) / scale);
    match value.abs() {
        0.0 => "0".to_string(),
        size if size >= 1e3 => large_figure(value),
        size if size >= 100.0 => rounded(1.0),
        size if size >= 10.0 => rounded(10.0),
        size if size >= 1.0 => rounded(100.0),
        // Written out: "0.00000012", where JavaScript's own text is "1.2e-7".
        _ => format_number_precision(value, 2)
            .parse::<f64>()
            .map(|value| value.to_string())
            .unwrap_or_default(),
    }
}

/// 1500 as "1.5K", as only a value past the largest unit is written.
fn large_figure(value: f64) -> String {
    let (divisor, letter) = match value.abs() {
        size if size >= 1e15 => (1e15, 'P'),
        size if size >= 1e12 => (1e12, 'T'),
        size if size >= 1e9 => (1e9, 'B'),
        size if size >= 1e6 => (1e6, 'M'),
        _ => (1e3, 'K'),
    };
    let figure = format_number_to_fixed(value / divisor, 2);
    let figure = figure.trim_end_matches('0').trim_end_matches('.');
    format!("{figure}{letter}")
}

/// `Math.round`: a half goes up, below 0 too.
fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// "96.00%", and "0.004%", which two digits after the point would call nothing.
fn percent_text(value: f64) -> String {
    let figure = if value != 0.0 && value.abs() < 0.005 {
        plain_number(value)
    } else {
        format_number_to_fixed(value, 2)
    };
    format!("{figure}%")
}

/// Every digit of a whole number, and at most two after the point of another. A small fraction
/// has as many as say how large it is: 0.0041.
pub(crate) fn plain_number(value: f64) -> String {
    if value.fract() == 0.0 || !value.is_finite() {
        return js_number(value);
    }
    let digits = match value.abs() {
        size if size < 0.1 => (1 - size.log10().floor() as i32).clamp(2, 12) as usize,
        _ => 2,
    };
    format_number_to_fixed(value, digits)
        .parse::<f64>()
        .map(js_number)
        .unwrap_or_default()
}

/// A unit as it stands behind a figure: "°C" for "Cel", "packets/s" for "{packets}/s".
fn symbol(unit: &str) -> String {
    let known_symbol = |unit: &str| names_of(unit).and_then(|(_, symbol)| symbol);
    if !unit.contains('/') {
        return known_symbol(unit).unwrap_or(unit).to_string();
    }
    let parts: Vec<&str> = unit
        .split('/')
        .map(str::trim)
        .map(|part| match annotation(part) {
            Some(counted) if !counted.is_empty() => counted.trim(),
            _ if part == "1" => "",
            _ => known_symbol(part).unwrap_or(part),
        })
        .collect();
    parts.join("/")
}

/// The name and the symbol of a unit as its source writes it (`readableUnitMap` and
/// `compactUnitMap` of `ValueFormatter.ts`). A unit whose short name could be mistaken has no
/// symbol: `a` is also a year.
const NAMES: &[(&[&str], &str, Option<&str>)] = &[
    (&["by", "byte", "bytes"], "Bytes", Some("B")),
    (&["b"], "Bytes", None),
    (&["kby"], "Kilobytes", Some("kB")),
    (&["mby"], "Megabytes", Some("MB")),
    (&["gby"], "Gigabytes", Some("GB")),
    (&["tby"], "Terabytes", Some("TB")),
    (&["pby"], "Petabytes", Some("PB")),
    (&["kiby"], "Kibibytes", Some("KiB")),
    (&["miby"], "Mebibytes", Some("MiB")),
    (&["giby"], "Gibibytes", Some("GiB")),
    (&["tiby"], "Tebibytes", Some("TiB")),
    (&["piby"], "Pebibytes", Some("PiB")),
    (&["bit", "bits"], "Bits", Some("bit")),
    (&["kbit"], "Kilobits", Some("kbit")),
    (&["mbit"], "Megabits", Some("Mbit")),
    (&["gbit"], "Gigabits", Some("Gbit")),
    (
        &["ns", "nanosecond", "nanoseconds"],
        "Nanoseconds",
        Some("ns"),
    ),
    (
        &["us", "µs", "microsecond", "microseconds"],
        "Microseconds",
        Some("µs"),
    ),
    (
        &["ms", "millisecond", "milliseconds"],
        "Milliseconds",
        Some("ms"),
    ),
    (&["s", "sec", "second", "seconds"], "Seconds", Some("s")),
    (&["min", "minute", "minutes"], "Minutes", Some("min")),
    (&["h", "hr", "hour", "hours"], "Hours", Some("h")),
    (&["d", "day", "days"], "Days", Some("d")),
    (&["%", "percent"], "Percent", Some("%")),
    (&["hz"], "Hertz", Some("Hz")),
    (&["khz"], "Kilohertz", Some("kHz")),
    (&["mhz"], "Megahertz", Some("MHz")),
    (&["ghz"], "Gigahertz", Some("GHz")),
    (&["cel"], "Celsius", Some("°C")),
    (&["[degf]"], "Fahrenheit", Some("°F")),
    (&["k"], "Kelvin", None),
    (&["v"], "Volts", Some("V")),
    (&["a"], "Amperes", None),
    (&["w"], "Watts", Some("W")),
    (&["kw"], "Kilowatts", Some("kW")),
    (&["j"], "Joules", Some("J")),
];

fn names_of(unit: &str) -> Option<(&'static str, Option<&'static str>)> {
    let unit = unit.trim().to_lowercase();
    NAMES
        .iter()
        .find(|(written, ..)| written.contains(&unit.as_str()))
        .map(|(_, name, symbol)| (*name, *symbol))
}

#[cfg(test)]
mod tests;
