//! What a server's agent reported.

use super::*;
use crate::criteria::words::numbers::{bytes, hundredths, percentage};
use crate::criteria::{date_at, js_string, minutes_between};
use crate::criteria_types::{compute_disk_usage_percent, find_disk_metric, EVERY_ENTITY};
use crate::server_process_watch::{
    find_process, normalize, reported_processes, ProcessFilterKind, ProcessPresence,
};

/// How many disks a sentence names.
const LISTED_DISKS: usize = 10;

pub(super) fn last_report(judged: Judged<'_>) -> EvaluationText {
    let date = |field: &str| date_at(judged.response.get(field));
    let checked_at = date("timeNow").unwrap_or(judged.now);
    let reported_at = date("requestReceivedAt").unwrap_or(checked_at);
    let minutes = minutes_between(reported_at, checked_at) as f64;
    EvaluationSentence::new("Server heartbeat last received {{minutes}} minutes ago.")
        .with("minutes", hundredths(minutes))
        .into()
}

pub(super) fn cpu(judged: Judged<'_>) -> EvaluationText {
    const CPU: &str = "/basicInfrastructureMetrics/cpuMetrics";
    if judged.at(CPU).is_none() {
        return "CPU usage metrics were unavailable.".into();
    }
    let used = percent_at(judged, &format!("{CPU}/percentUsed"));
    let cores = match judged.count(&format!("{CPU}/cores")) {
        0.0 => String::new(),
        cores => format!(" across {cores} core{}", if cores > 1.0 { "s" } else { "" }),
    };
    format!("CPU Usage (in %) was {used}{cores}.").into()
}

pub(super) fn memory(judged: Judged<'_>) -> EvaluationText {
    const MEMORY: &str = "/basicInfrastructureMetrics/memoryMetrics";
    let Some(memory) = judged.at(MEMORY) else {
        return "Memory usage metrics were unavailable.".into();
    };
    let percent = percent_at(judged, &format!("{MEMORY}/percentUsed"));
    let (used, total) = (size_of(memory, "used"), size_of(memory, "total"));
    format!("Memory Usage (in %) was {percent} ({used} used of {total}).").into()
}

pub(super) fn disk(judged: Judged<'_>) -> EvaluationText {
    let options = judged.filter.get("serverMonitorOptions");
    let path = options
        .and_then(|options| options.get("diskPath")?.as_str())
        .filter(|path| !path.is_empty())
        .unwrap_or("/");
    let disks = judged.at("/basicInfrastructureMetrics/diskMetrics");
    let disks: Vec<Value> = disks
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|disk| disk.is_object())
        .cloned()
        .collect();
    if disks.is_empty() {
        return format!("Disk metrics for path {path} were unavailable.").into();
    }
    if path.trim() == EVERY_ENTITY {
        return fullest_of(&disks);
    }
    let Some(disk) = find_disk_metric(&disks, Some(path)) else {
        let mut paths = disks.iter().map(path_of);
        let named: Vec<&str> = paths.by_ref().take(LISTED_DISKS).collect();
        let more = match paths.count() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        return format!(
            "Disk metrics did not include path {path}: no disk the agent reported is mounted there \
             or is that device. It reported {}{more}.",
            named.join(", ")
        )
        .into();
    };
    let percent = compute_disk_usage_percent(disk).map_or("unavailable".to_string(), percentage);
    let [used, total, free] = ["used", "total", "free"].map(|size| size_of(disk, size));
    format!("Disk Usage (in %) on disk {path} was {percent} ({used} used of {total}, free {free}).")
        .into()
}

fn fullest_of(disks: &[Value]) -> EvaluationText {
    let count = disks.len();
    let used = |disk| Some((disk, compute_disk_usage_percent(disk)?));
    let fullest =
        disks
            .iter()
            .filter_map(used)
            .reduce(|fullest, next| if next.1 > fullest.1 { next } else { fullest });
    match fullest {
        Some((disk, used)) => format!(
            "Disk Usage (in %) of the fullest of the {count} disk(s) the agent reported, {}, was {}.",
            path_of(disk),
            percentage(used)
        ),
        None => format!("Disk usage was unavailable for the {count} disk(s) the agent reported."),
    }
    .into()
}

fn path_of(disk: &Value) -> &str {
    disk.get("diskPath")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn percent_at(judged: Judged<'_>, pointer: &str) -> String {
    let percent = judged.number(pointer).map(percentage);
    percent.unwrap_or_else(|| "unavailable".to_string())
}

fn size_of(metrics: &Value, field: &str) -> String {
    let size = metrics.get(field).and_then(Value::as_f64).map(bytes);
    size.unwrap_or_else(|| "?".to_string())
}

/// Judged as the filter judges it: a process that the agent did not report, and was not told to
/// look for, is neither running nor stopped.
pub(super) fn process(judged: Judged<'_>) -> Option<EvaluationText> {
    let kind = ProcessFilterKind::of_written(judged.check_on())?;
    let wanted = judged.filter.get("value").unwrap_or(&Value::Null);
    let named = if wanted.is_null() {
        String::new()
    } else {
        js_string(wanted)
    };
    let subject = match kind {
        ProcessFilterKind::Names => format!("rocess {named}"),
        ProcessFilterKind::Commands => format!("rocess with command {named}"),
        ProcessFilterKind::Pids => format!("rocess with PID {named}"),
    };
    let Some(processes) = reported_processes(judged.response) else {
        let the = if kind == ProcessFilterKind::Names {
            ""
        } else {
            "the "
        };
        return Some(
            format!(
                "The agent's report had no process list, so whether {the}p{subject} was running is \
                 not known."
            )
            .into(),
        );
    };
    let wanted = normalize(wanted);
    let count = judged.number("/basicInfrastructureMetrics/hostMetrics/numProcesses");
    let watched = judged.response.get("watchedProcesses");
    let named_by = if kind == ProcessFilterKind::Commands {
        "command"
    } else {
        "name"
    };
    let described = |by: &str, process: &Value| {
        let [named, pid] = [by, "pid"].map(|field| {
            let value = process.get(field).filter(|value| !value.is_null());
            value.map(js_string).unwrap_or_default()
        });
        format!("{named} (pid {pid})")
    };
    Some(match find_process(&processes, watched, count, kind, &wanted) {
        ProcessPresence::Running => {
            let running: Vec<String> = processes
                .iter()
                .filter(|process| is_wanted(process, watched, count, kind, &wanted))
                .map(|process| described(named_by, process))
                .collect();
            format!("P{subject} is running ({}).", running.join(", "))
        }
        ProcessPresence::Unknown => format!(
            "P{subject} is not among the {} processes the agent reported, and the agent had not yet \
             been told to look for it among all of the server's processes, so whether it was \
             running is not known.",
            processes.len()
        ),
        ProcessPresence::NotRunning => {
            let running: Vec<String> = processes
                .iter()
                .map(|process| described("name", process))
                .collect();
            format!("P{subject} was not running. Active processes: {}.", listed(&running))
        }
    }
    .into())
}

fn is_wanted(
    process: &Value,
    watched: Option<&Value>,
    count: Option<f64>,
    kind: ProcessFilterKind,
    wanted: &str,
) -> bool {
    find_process(&[process], watched, count, kind, wanted) == ProcessPresence::Running
}
