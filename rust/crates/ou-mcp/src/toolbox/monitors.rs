//! Monitors and their status (`Common/Server/Utils/AI/Toolbox/MonitorTools.ts`), with what a status
//! is worth: a monitor nobody checks, or nothing has checked yet, holds one no check stands
//! behind (`MonitoringOff`, `MonitorFirstCheck` and `MonitorRowStatus` in `Common/Utils/Monitor`).

use std::cmp::Ordering;

use chrono::{DateTime, Duration, Utc};
use ou_ai::read_widgets::{Column, ReadCard, ReadWidget, Shown};
use ou_ai::setup_actions::words::{term, text as said, Sentence};
use ou_db_pg::PgRow;
use ou_monitor::schedule::{next_execution, normalize_interval};
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{
    any_of, contains, is_set, moment, moment_text, number, object, plain, related,
    saying_what_is_hidden, text, value_of, Page, Reader,
};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::{field, figure, named};
use super::ToolOutput;

const ARCHIVED_NOTE: &str = "This monitor is archived: it is not being monitored, so its status is the one it had when it was archived. Unarchive it to monitor it again.";

const MONITORING_OFF_NOTE: &str = "This monitor's monitoring is turned off: nothing checks it, so its status is only what its last check saw before monitoring was turned off, not a live one. Turn its monitoring on to check it again.";

const NOT_CHECKED_YET_NOTE: &str = "Nothing has checked this monitor yet: its status is only the operational status every monitor is created in, not the result of a check. Do not report it as up or as down; say it has not been checked yet, and why, as notCheckedYet says (Waiting for data: its first result has not come back yet; No results yet: its first result is overdue; Paused: an incident or scheduled maintenance holds its checks; No Probe Enabled or Probes Disconnected: no probe can check it).";

const MONITORING_OFF_LIST_NOTE: &str = "Rows with monitoringOff=true are monitors whose monitoring is turned off: nothing checks them, so their currentStatus is only what their last check saw before monitoring was turned off. Do not report them as down or as up now; say their monitoring is off. They are listed after the monitors that are checked.";

const NOT_CHECKED_YET_LIST_NOTE: &str = "Rows with notCheckedYet are monitors nothing has checked yet: their currentStatus is only the operational status every monitor is created in, not the result of a check. Do not report them as up or as down; say they have not been checked yet, and why, as notCheckedYet says (Waiting for data: the first result has not come back yet; No results yet: the first result is overdue; Paused: an incident or scheduled maintenance holds its checks; No Probe Enabled or Probes Disconnected: no probe can check it).";

/// The colour of a status that is not a live one (`MONITOR_ROW_STATUS_COLORS`).
const NOT_LIVE: &str = "#6b7280";

/// Each type of monitor, by the type picker's name for it (`getMonitorTypeTitle`).
const TYPE_NAMES: [(&str, &str); 40] = [
    ("API", "API"),
    ("Manual", "Manual"),
    ("Website", "Website"),
    ("Ping", "Ping"),
    ("Kubernetes", "Kubernetes"),
    ("Docker", "Docker Container"),
    ("Host", "Host"),
    ("Podman", "Podman Container"),
    ("Docker Swarm", "Docker Swarm"),
    ("Proxmox", "Proxmox"),
    ("OpenStack", "OpenStack"),
    ("VMware", "VMware"),
    ("XCP-ng", "XCP-ng"),
    ("Ceph", "Ceph"),
    ("Storage Array", "Storage Array"),
    ("IoT Device", "IoT Device"),
    ("IP", "IP"),
    ("Incoming Request", "Incoming Request"),
    ("Incoming Email", "Incoming Email"),
    ("Port", "Port"),
    ("Server", "Server / VM"),
    ("Probe Status", "Probe Status"),
    ("SSL Certificate", "SSL Certificate"),
    ("SQL Query", "SQL Query"),
    ("Database", "Database Health"),
    ("Synthetic Monitor", "Synthetic Monitor"),
    ("Custom JavaScript Code", "Custom JavaScript Code"),
    ("Logs", "Logs"),
    ("Security Events", "Security Events"),
    ("AI / LLM", "AI / LLM"),
    ("Exceptions", "Exceptions"),
    ("Traces", "Traces"),
    ("Metrics", "Metrics"),
    ("Profiles", "Profiles"),
    ("Network Device", "Network Device"),
    ("DNS", "DNS"),
    ("NTP", "NTP"),
    ("DNSSEC", "DNSSEC"),
    ("Domain", "Domain"),
    ("External Status Page", "External Status Page"),
];

/// Why nothing has checked a monitor yet, as its row and its card say it, and its colour.
fn waiting(why: &str) -> Option<(Sentence, &'static str)> {
    let (said, color) = match why {
        "Waiting for data" => ("Waiting for data", NOT_LIVE),
        "No results yet" => ("No results yet", "#d97706"),
        "Paused" => ("Paused", NOT_LIVE),
        "No Probe Enabled" => ("No Probe Enabled", "#ef4444"),
        "Probes Disconnected" => ("Probes Disconnected", "#ef4444"),
        _ => return None,
    };
    Some((Sentence::plain(said), color))
}

/// The types whose first result is due by a time: what probes check, and what a worker evaluates
/// over telemetry or infrastructure (`MonitorTypeFamily`). A heartbeat, an agent, a network device
/// and a probe's own status wait for as long as it takes.
const CHECKED_ON_A_SCHEDULE: [&str; 34] = [
    "API",
    "Website",
    "IP",
    "Ping",
    "Port",
    "SSL Certificate",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "SQL Query",
    "Database",
    "External Status Page",
    "Logs",
    "Metrics",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

/// What a monitor's row is read with to know what its status is worth (`MONITOR_ROW_STATUS_SELECT`).
fn select() -> Value {
    json!({
        "_id": true, "name": true, "isArchived": true, "disableActiveMonitoring": true,
        "disableActiveMonitoringBecauseOfManualIncident": true,
        "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent": true,
        "isNoProbeEnabledOnThisMonitor": true, "isAllProbesDisconnectedFromThisMonitor": true,
        "monitorType": true, "firstMeasuredAt": true, "createdAt": true,
        "monitoringInterval": true,
        "currentMonitorStatus": {
            "name": true, "color": true, "isOperationalState": true, "isOfflineState": true,
            "priority": true,
        },
    })
}

fn status_of(monitor: &PgRow) -> Option<&Map<String, Value>> {
    monitor
        .get("currentMonitorStatus")
        .and_then(Value::as_object)
}

/// Whether a monitor's monitoring is turned off (`MonitoringOff.isOff`).
pub(super) fn is_off(monitor: &PgRow) -> bool {
    is_set(monitor, "disableActiveMonitoring")
}

/// Whether a monitor's first result should have come by `now`
/// (`MonitorFirstCheckOverdue.isFirstCheckOverdue`): it was due at the first run its schedule had
/// after it was made, and has two more to come in, or five minutes.
fn is_first_check_overdue(monitor: &PgRow, now: DateTime<Utc>) -> bool {
    let Some(created_at) = plain(monitor, "createdAt").and_then(moment) else {
        return false;
    };
    if !text(monitor, "monitorType")
        .is_some_and(|kind| CHECKED_ON_A_SCHEDULE.contains(&kind.as_str()))
    {
        return false;
    }
    let runs = text(monitor, "monitoringInterval")
        .and_then(|interval| normalize_interval(&interval))
        .and_then(|cron| {
            let first = next_execution(&cron, created_at)?;
            Some((first, next_execution(&cron, first)? - first))
        });
    // A schedule nobody can read is a run a minute.
    let (due, spacing) = runs.unwrap_or((created_at + Duration::minutes(1), Duration::minutes(1)));
    now - due > (spacing * 2).max(Duration::minutes(5))
}

/// Whether nothing has checked `monitor` yet, while it holds the operational status it was made
/// in. Not once something has, nor for one nobody checks, or whose status something else set.
pub(super) fn is_not_checked_yet(monitor: &PgRow) -> bool {
    let is_monitored = !is_set(monitor, "isArchived") && !is_off(monitor);
    // Read and empty: nothing has measured it. Nobody measures a Manual monitor.
    let is_never_measured = monitor.get("firstMeasuredAt").is_some_and(Value::is_null)
        && text(monitor, "monitorType").is_some_and(|kind| kind != "Manual");
    let is_as_made = status_of(monitor).is_some_and(|status| {
        is_set(status, "isOperationalState") && !is_set(status, "isOfflineState")
    });
    is_monitored && is_never_measured && is_as_made
}

/// Why nothing has checked `monitor` yet ([`is_not_checked_yet`]), in the Monitors list's words
/// (`getNotCheckedYet`).
fn not_checked_yet(monitor: &PgRow, now: DateTime<Utc>) -> Option<&'static str> {
    if !is_not_checked_yet(monitor) {
        return None;
    }
    let is_paused = is_set(monitor, "disableActiveMonitoringBecauseOfManualIncident")
        || is_set(
            monitor,
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
        );
    Some(if is_set(monitor, "isNoProbeEnabledOnThisMonitor") {
        "No Probe Enabled"
    } else if is_set(monitor, "isAllProbesDisconnectedFromThisMonitor") {
        "Probes Disconnected"
    } else if is_paused {
        "Paused"
    } else if is_first_check_overdue(monitor, now) {
        "No results yet"
    } else {
        "Waiting for data"
    })
}

/// A list's order: what is checked before what is not, what is broken first, the worst of it
/// first, then by name.
fn problems_first(a: &PgRow, b: &PgRow) -> Ordering {
    let name = |monitor: &PgRow| text(monitor, "name").unwrap_or_default().to_lowercase();
    let is_fine = |monitor: &PgRow| {
        status_of(monitor)
            .and_then(|status| plain(status, "isOperationalState"))
            .and_then(Value::as_bool)
            != Some(false)
    };
    let priority = |monitor: &PgRow| {
        status_of(monitor)
            .and_then(|status| number(status, "priority"))
            .unwrap_or(0.0)
    };
    let by_name = || name(a).cmp(&name(b));
    match (is_off(a), is_off(b)) {
        (true, true) => by_name(),
        (false, false) => is_fine(a)
            .cmp(&is_fine(b))
            .then_with(|| priority(b).total_cmp(&priority(a)))
            .then_with(by_name),
        (a, b) => a.cmp(&b),
    }
}

/// A monitor's card (`getMonitorCardWords`), of its row: under its name what the Monitors list
/// says of it, which is Disabled when nothing checks it, and why when nothing has yet. The status
/// it was left in is then its last one, or none a check saw.
fn card(row: &Row) -> ReadCard {
    let is = |key: &str| field(row, key) == json!(true);
    let (is_archived, is_off) = (is("archived"), is("monitoringOff"));
    let status = field(row, "currentStatus");
    let waits = field(row, "notCheckedYet")
        .as_str()
        .filter(|_| !is_archived && !is_off)
        .and_then(waiting);
    let mut facts: Vec<(Shown, Shown)> = Vec::new();
    let mut fact = |name: &'static str, value: Shown| {
        if value != Shown::Data(Value::Null) {
            facts.push((term(name).into(), value));
        }
    };
    fact("Type", named(field(row, "type"), &TYPE_NAMES));
    if waits.is_none() {
        let name = if is_off { "Last status" } else { "Status" };
        fact(name, status.clone().into());
    }
    if is_archived {
        fact("Archived", term("Yes - not monitored").into());
    }
    if is_off {
        fact("Monitoring", term("Off - not checked").into());
    }
    fact("Owner teams", field(row, "ownerTeams").into());
    fact("Owner users", field(row, "ownerUsers").into());
    let (line, color) = match waits {
        _ if is_off => (vec![Sentence::plain("Disabled").into()], json!(NOT_LIVE)),
        Some((why, color)) => (vec![why.into()], json!(color)),
        None if status.is_null() => (Vec::new(), Value::Null),
        None if is_archived => (vec![status.into()], json!(NOT_LIVE)),
        None => (vec![status.into()], field(row, "statusColor")),
    };
    let name = field(row, "name").as_str().unwrap_or_default().to_owned();
    ReadCard {
        title: format!("Monitor {name}").trim().to_owned(),
        heading: match name.is_empty() {
            true => "Monitor".to_owned(),
            false => name,
        },
        kind: "Monitor",
        line,
        facts,
        status_color: color.as_str().map(str::to_owned),
    }
}

/// The table of the monitors listed (`getMonitorsTable`), each by its name, its type and its
/// status: Disabled when nothing checks it, and why when nothing has yet.
fn table(title: &Sentence, problems_only: bool, rows: &[Row]) -> Option<ReadWidget> {
    let is_off = |row: &Row| field(row, "monitoringOff") == json!(true);
    let cells = rows
        .iter()
        .map(|row| {
            let waits = field(row, "notCheckedYet").as_str().and_then(waiting);
            let status = match waits {
                _ if is_off(row) => term("Disabled").into(),
                Some((why, _)) => why.into(),
                None => field(row, "currentStatus").into(),
            };
            vec![
                field(row, "name").into(),
                named(field(row, "type"), &TYPE_NAMES),
                status,
            ]
        })
        .collect();
    let columns = [
        Column::text("name", "Monitor"),
        Column::text("type", "Type"),
        Column::text("currentStatus", "Status"),
    ];
    let order = if problems_only {
        "Non-operational monitors only"
    } else if rows.iter().any(is_off) {
        "Non-operational first, Disabled last"
    } else {
        "Non-operational monitors first"
    };
    (!rows.is_empty())
        .then(|| ReadWidget::table(title, &columns, cells).saying(&Sentence::plain(order)))
}

/// One monitor, with its owners and when its status last changed.
async fn one_monitor(
    read: Reader<'_>,
    id: &str,
    now: DateTime<Utc>,
) -> Result<ToolOutput, ToolError> {
    let monitor = read
        .records(
            "Monitor",
            json!({ "_id": id }),
            select(),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let timeline = read
        .records(
            "MonitorStatusTimeline",
            json!({ "monitorId": id, "projectId": read.project_id() }),
            json!({ "createdAt": true, "monitorStatus": { "name": true } }),
            json!({ "createdAt": "DESC" }),
            Page::first(20),
        )
        .await?;
    let mut rows: Vec<Row> = Vec::new();
    let mut notes: Vec<&str> = Vec::new();
    let mut hidden = Vec::new();
    if let Some(monitor) = &monitor {
        let (teams, users) = read
            .owners(
                ["MonitorOwnerTeam", "MonitorOwnerUser"],
                "monitorId",
                id,
                10,
                &mut hidden,
            )
            .await?;
        let is_archived = is_set(monitor, "isArchived");
        let waits = not_checked_yet(monitor, now);
        rows.push(vec![
            ("record", json!("monitor")),
            ("id", value_of(monitor, "_id")),
            ("name", value_of(monitor, "name")),
            ("type", value_of(monitor, "monitorType")),
            (
                "currentStatus",
                json!(related(monitor, "currentMonitorStatus", "name")),
            ),
            (
                "statusColor",
                json!(related(monitor, "currentMonitorStatus", "color")),
            ),
            ("ownerTeams", json!(teams)),
            ("ownerUsers", json!(users)),
            ("archived", json!(is_archived.then_some(true))),
            ("monitoringOff", json!(is_off(monitor).then_some(true))),
            ("notCheckedYet", json!(waits)),
        ]);
        notes.extend(
            [
                is_archived.then_some(ARCHIVED_NOTE),
                is_off(monitor).then_some(MONITORING_OFF_NOTE),
                waits.map(|_| NOT_CHECKED_YET_NOTE),
            ]
            .into_iter()
            .flatten(),
        );
    }
    rows.extend(timeline.iter().map(|change| {
        vec![
            ("record", json!("statusChange")),
            ("status", json!(related(change, "monitorStatus", "name"))),
            ("at", moment_text(change, "createdAt")),
        ]
    }));
    let shown = monitor.as_ref().and(rows.first()).map(card);
    let mut result = serialize_rows(&rows, HIDE_ALL);
    notes.push(&result.text);
    result.text = saying_what_is_hidden(&hidden, notes.join("\n"));
    let name = monitor
        .as_ref()
        .and_then(|monitor| text(monitor, "name"))
        .unwrap_or_else(|| id.to_owned());
    Ok(ToolOutput::of(
        result,
        Sentence::of(
            "Monitor {{name}} + status timeline",
            vec![("name", said(name))],
        ),
        CitationTarget::page("MonitorView").with("monitorId", id),
    )
    .showing(shown.map(ReadWidget::from)))
}

/// The project's statuses whose name is `wanted`, or else holds it: their ids. `Err` with every
/// status there is when none does, for the agent to ask again with one.
async fn status_ids(
    read: Reader<'_>,
    wanted: &str,
) -> Result<Result<Vec<String>, String>, ToolError> {
    let statuses = read
        .records(
            "MonitorStatus",
            json!({}),
            json!({ "_id": true, "name": true }),
            json!({ "priority": "ASC" }),
            Page::first(100),
        )
        .await?;
    let wanted = wanted.to_lowercase();
    let named = |matches: &dyn Fn(&str) -> bool| -> Vec<String> {
        statuses
            .iter()
            .filter(|status| matches(&text(status, "name").unwrap_or_default().to_lowercase()))
            .filter_map(|status| text(status, "_id"))
            .collect()
    };
    let mut ids = named(&|name| name == wanted);
    if ids.is_empty() {
        ids = named(&|name| name.contains(&wanted));
    }
    Ok(match ids.is_empty() {
        false => Ok(ids),
        true => Err(statuses
            .iter()
            .filter_map(|status| text(status, "name"))
            .collect::<Vec<_>>()
            .join(", ")),
    })
}

/// `query_monitors`: the project's monitors, what is broken first, or one of them in full.
pub(super) async fn query_monitors(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    // One clock for the page: every row judges an overdue first result by it.
    let now = args.now();
    if let Some(id) = args.string("monitorId") {
        return one_monitor(read, id, now).await;
    }
    let page = Page::asked(&args, 25, 50);
    let problems_only = args.boolean("problemsOnly") == Some(true);
    let status_name = args.string("monitorStatusName");

    // An archived monitor is not monitored: its status is none of now.
    let mut query = Map::from_iter([("isArchived".to_owned(), json!(false))]);
    if let Some(words) = args.string("nameSearch") {
        query.insert("name".to_owned(), contains(words));
    }
    if problems_only {
        // By the status's flag, not its name: a project names its own. Nothing checks a monitor
        // whose monitoring is off, so it is no problem now.
        query.insert("disableActiveMonitoring".to_owned(), json!(false));
        query.insert(
            "currentMonitorStatus".to_owned(),
            json!({ "isOperationalState": false, "projectId": read.project_id() }),
        );
    }
    if let Some(wanted) = status_name {
        match status_ids(read, wanted).await? {
            Ok(ids) => {
                query.insert("disableActiveMonitoring".to_owned(), json!(false));
                query.insert("currentMonitorStatusId".to_owned(), any_of(&ids));
            }
            Err(available) => {
                let available = match available.is_empty() {
                    true => "(none)",
                    false => &available,
                };
                return Ok(ToolOutput::of(
                    Serialized {
                        text: format!("No monitor status matches \"{wanted}\". Statuses in this project: {available}. Retry with one of these names, or use problemsOnly=true for all non-operational monitors."),
                        row_count: 0,
                        redaction_count: 0,
                        is_truncated: false,
                    },
                    Sentence::of(
                        "Monitors in status \"{{status}}\" ({{count}} found)",
                        vec![("status", said(wanted)), ("count", figure(0))],
                    ),
                    CitationTarget::page("Monitors"),
                ));
            }
        }
    }
    let query = Value::Object(query);
    let mut monitors = read
        .records(
            "Monitor",
            query.clone(),
            select(),
            // What is checked first, so a page never trades one of them for one that is not.
            json!({ "disableActiveMonitoring": "ASC", "name": "ASC" }),
            page,
        )
        .await?;
    let total = read.count("Monitor", object(query)).await?;
    monitors.sort_by(problems_first);

    let waits: Vec<Option<&str>> = monitors
        .iter()
        .map(|monitor| not_checked_yet(monitor, now))
        .collect();
    let rows: Vec<Row> = monitors
        .iter()
        .zip(&waits)
        .map(|(monitor, waits)| {
            vec![
                ("id", value_of(monitor, "_id")),
                ("name", value_of(monitor, "name")),
                ("type", value_of(monitor, "monitorType")),
                (
                    "currentStatus",
                    json!(related(monitor, "currentMonitorStatus", "name")),
                ),
                (
                    "statusColor",
                    json!(related(monitor, "currentMonitorStatus", "color")),
                ),
                (
                    "isOperational",
                    status_of(monitor)
                        .map_or(Value::Null, |status| value_of(status, "isOperationalState")),
                ),
                ("monitoringOff", json!(is_off(monitor).then_some(true))),
                ("notCheckedYet", json!(waits)),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let lines: Vec<&str> = [
        monitors
            .iter()
            .any(is_off)
            .then_some(MONITORING_OFF_LIST_NOTE),
        waits
            .iter()
            .any(Option::is_some)
            .then_some(NOT_CHECKED_YET_LIST_NOTE),
        Some(result.text.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect();
    result.text = page.saying_which_rows(rows.len(), total, &lines.join("\n"));
    let is_paged = total > rows.len() as u64;
    let (title, label) = match (status_name.is_some(), problems_only, is_paged) {
        (true, _, false) => (
            "Monitors in status \"{{status}}\" ({{count}})",
            "Monitors in status \"{{status}}\" ({{count}} found)",
        ),
        (true, _, true) => (
            "Monitors in status \"{{status}}\" ({{count}})",
            "Monitors in status \"{{status}}\" ({{count}} of {{total}})",
        ),
        (false, true, false) => (
            "Monitors with problems ({{count}})",
            "Monitors with problems ({{count}} found)",
        ),
        (false, true, true) => (
            "Monitors with problems ({{count}})",
            "Monitors with problems ({{count}} of {{total}})",
        ),
        (false, false, false) => ("Monitors ({{count}})", "Monitors ({{count}} found)"),
        (false, false, true) => ("Monitors ({{count}})", "Monitors ({{count}} of {{total}})"),
    };
    let mut values = vec![("count", figure(rows.len()))];
    values.extend(status_name.map(|status| ("status", said(status))));
    let listed = table(&Sentence::of(title, values.clone()), problems_only, &rows);
    values.extend(is_paged.then(|| ("total", figure(total))));
    Ok(ToolOutput::of(
        result,
        Sentence::of(label, values),
        CitationTarget::page("Monitors"),
    )
    .showing(listed))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn monitor(more: Value) -> PgRow {
        let mut row = object(json!({
            "monitorType": "Website", "firstMeasuredAt": null, "monitoringInterval": "* * * * *",
            "createdAt": "2026-01-01T00:00:10Z",
            "currentMonitorStatus": { "name": "Operational", "isOperationalState": true },
        }));
        row.extend(object(more));
        row
    }

    #[test]
    fn a_status_no_check_stands_behind_is_said_to_be_none() -> TestResult {
        let at = |minutes: i64| -> Result<DateTime<Utc>, chrono::ParseError> {
            Ok("2026-01-01T00:00:10Z".parse::<DateTime<Utc>>()? + Duration::minutes(minutes))
        };
        for (more, minutes, wanted) in [
            (json!({}), 3, Some("Waiting for data")),
            (json!({}), 7, Some("No results yet")),
            // Once an hour: due on the hour, and two more to come in.
            (
                json!({ "monitoringInterval": "Every hour" }),
                2 * 60,
                Some("Waiting for data"),
            ),
            (
                json!({ "monitoringInterval": "Every hour" }),
                3 * 60 + 1,
                Some("No results yet"),
            ),
            // A heartbeat is due by no time.
            (
                json!({ "monitorType": "Incoming Request" }),
                60 * 24,
                Some("Waiting for data"),
            ),
            (
                json!({ "isNoProbeEnabledOnThisMonitor": true }),
                0,
                Some("No Probe Enabled"),
            ),
            (
                json!({ "disableActiveMonitoringBecauseOfManualIncident": true }),
                60,
                Some("Paused"),
            ),
            (
                json!({ "firstMeasuredAt": "2026-01-01T00:01:00Z" }),
                60,
                None,
            ),
            (json!({ "monitorType": "Manual" }), 60, None),
            (json!({ "disableActiveMonitoring": true }), 60, None),
            (
                json!({ "currentMonitorStatus": { "name": "Offline", "isOperationalState": false } }),
                60,
                None,
            ),
        ] {
            assert_eq!(
                not_checked_yet(&monitor(more.clone()), at(minutes)?),
                wanted,
                "{more}"
            );
        }
        Ok(())
    }

    #[test]
    fn what_is_broken_leads_and_what_nobody_checks_comes_last() {
        let named = |name: &str, priority: i64, fine: bool, off: bool| {
            object(json!({
                "name": name, "disableActiveMonitoring": off,
                "currentMonitorStatus": { "isOperationalState": fine, "priority": priority },
            }))
        };
        let mut monitors = [
            named("off", 9, false, true),
            named("b up", 1, true, false),
            named("slow", 2, false, false),
            named("A up", 1, true, false),
            named("down", 3, false, false),
        ];
        monitors.sort_by(problems_first);
        let order: Vec<_> = monitors
            .iter()
            .filter_map(|row| text(row, "name"))
            .collect();
        assert_eq!(order, ["down", "slow", "A up", "b up", "off"]);
    }
}
