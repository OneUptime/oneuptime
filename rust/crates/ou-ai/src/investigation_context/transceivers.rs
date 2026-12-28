//! What an investigation is told of a network device's transceivers (Node's
//! `NetworkTransceiverContext`): a switch that still answers, whose interface is down and whose
//! optic is suddenly not detected, or whose received power has fallen for weeks, says a lot. The
//! rows are those of the query_network_transceivers tool.

use std::fmt::Write as _;

use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{Reads, Subject};
use crate::ai_memory::{any_of, read_or_nothing, text_at, MemoryReader};
use crate::toolbox::format_transceiver_rows;

/// The most transceivers of one device listed.
const MAX_LISTED: usize = 12;
/// How many days its received power is compared over (`TRANSCEIVER_RX_BASELINE_DAYS`).
const BASELINE_DAYS: u32 = 30;
/// The shortest port name looked for in what the record says.
const MIN_PORT_NAME_LENGTH: usize = 3;

/// The "## Transceivers" section; empty unless one of the record's monitors watches a network
/// device that reports transceivers.
pub(super) async fn section(reads: &Reads<'_>, subject: &Subject) -> Result<String, DbError> {
    let monitors: Vec<Uuid> = subject.monitors.iter().map(|(id, _)| *id).collect();
    let watching = rows(
        reads,
        "Monitor",
        &monitors,
        &["monitorSteps"],
        Some(("monitorType", "Network Device")),
    )
    .await?;
    let mut devices: Vec<Uuid> = Vec::new();
    for device in watching.iter().flat_map(watched_devices) {
        if !devices.contains(&device) {
            devices.push(device);
        }
    }
    let devices = rows(
        reads,
        "NetworkDevice",
        &devices,
        &["name", "transceiverSnapshot"],
        None,
    )
    .await?;
    let blocks: Vec<String> = devices
        .iter()
        .filter_map(|device| of_device(device, subject))
        .collect();
    if blocks.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("\n\n## Transceivers (SFP, SFP+, QSFP optics) of the affected network device\nAs of the device's last poll. \"health\" is judged against the device's own warning and alarm thresholds; \"rxPowerDropFromBestDayDb\" is how far the received power is below its best daily average of the last {BASELINE_DAYS} days. A port whose optic is \"not detected\" had one and lost it while the port stayed enabled.\n\n{}", blocks.join("\n\n")))
}

/// The rows of `table` among `ids` that each reader of the record may read.
async fn rows(
    reads: &Reads<'_>,
    table: &'static str,
    ids: &[Uuid],
    columns: &[&str],
    condition: Option<(&str, &str)>,
) -> Result<Vec<PgRow>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(reads.project_id.to_string()));
    query.insert("_id".to_string(), any_of(ids));
    if let Some((column, value)) = condition {
        query.insert(column.to_string(), json!(value));
    }
    let select = columns
        .iter()
        .chain(&["_id"])
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    read_or_nothing(
        reads.db,
        table,
        query,
        select,
        None,
        u32::try_from(ids.len()).unwrap_or(u32::MAX),
        MemoryReader::Audience(reads.audience),
    )
    .await
}

/// The network devices a monitor's steps watch.
fn watched_devices(monitor: &PgRow) -> Vec<Uuid> {
    let steps = monitor.get("monitorSteps");
    let steps = steps.and_then(|steps| steps.pointer("/value/monitorStepsInstanceArray"));
    steps
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.pointer("/value/networkDeviceMonitor/networkDeviceId"))
        .filter_map(|id| Uuid::parse_str(&ou_db_pg::relation_id::read(id)?).ok())
        .collect()
}

/// One device's transceivers, those the record is about first, then those with a problem.
fn of_device(device: &PgRow, subject: &Subject) -> Option<String> {
    let (mut optics, _) = format_transceiver_rows(device.get("transceiverSnapshot"), None, false);
    if optics.is_empty() {
        return None;
    }
    let total = optics.len();
    let counted = |health: &str| {
        let of_it = optics
            .iter()
            .filter(|optic| optic["health"] == json!(health));
        of_it.count()
    };
    let mut text = format!(
        "### {}\n{total} transceiver(s): {} not detected, {} past an alarm threshold, {} past a warning threshold, {} healthy",
        text_at(device, "name").filter(|name| !name.is_empty()).unwrap_or("Network device"),
        counted("notDetected"),
        counted("alarm"),
        counted("warning"),
        counted("healthy")
    );
    for (health, what) in [
        ("notJudged", "without thresholds to judge by"),
        ("portDisabled", "in disabled ports"),
    ] {
        let count = counted(health);
        if count > 0 {
            let _ = write!(text, ", {count} {what}");
        }
    }
    text.push('.');

    optics.sort_by_key(|optic| !is_about(subject, optic));
    for optic in optics.iter().take(MAX_LISTED) {
        let _ = write!(text, "\n- {optic}");
    }
    if total > MAX_LISTED {
        let _ = write!(
            text,
            "\n- {} more transceiver(s) not listed; read them with query_network_transceivers.",
            total - MAX_LISTED
        );
    }
    Some(text)
}

/// Whether the record is about the port of `optic`: its series is the port's, or its title or root
/// cause names it.
fn is_about(subject: &Subject, optic: &Value) -> bool {
    let folded = |text: Option<&Value>| {
        let text = text.and_then(Value::as_str).unwrap_or_default();
        text.trim().to_lowercase()
    };
    let label = |key: &str| folded(subject.series_labels.get(key));
    let labels = [label("interfaceName"), label("interfaceAlias")];
    let cause = subject.root_cause.as_deref().unwrap_or_default();
    let said = format!("{}\n{cause}", subject.title).to_lowercase();
    [folded(optic.get("port")), folded(optic.get("portAlias"))]
        .iter()
        .filter(|name| !name.is_empty())
        .any(|name| {
            labels.contains(name)
                || (name.chars().count() >= MIN_PORT_NAME_LENGTH && mentions_port(&said, name))
        })
}

/// Whether `text` names the port as a whole: "gi1/0/1" is not named by "gi1/0/17".
pub(super) fn mentions_port(text: &str, port: &str) -> bool {
    let goes_on = |letter: Option<char>| {
        letter.is_some_and(|letter| {
            letter.is_ascii_lowercase() || letter.is_ascii_digit() || "/_-".contains(letter)
        })
    };
    text.match_indices(port).any(|(at, port)| {
        !goes_on(text[..at].chars().next_back()) && !goes_on(text[at + port.len()..].chars().next())
    })
}
