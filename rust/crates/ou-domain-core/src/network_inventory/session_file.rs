//! A log session's lines as a file (#9966): what a vendor's support asks for when an app
//! misbehaves on a device - a Logcat text file, as `logcat -v threadtime` prints it: the date and
//! time to the millisecond, the process and thread ids, the priority letter, the tag padded to
//! eight, then the message, each of its lines with the same prefix. A buffer's lines start with
//! Logcat's own "--------- beginning of main", and the head is written as these dividers are, so
//! that tools that read Logcat's text read past it. Times are in UTC, with the year in the head:
//! threadtime has none, and a device's own zone is not known.
//!
//! The lines are the ones OneUptime keeps of the session, read with the reader's own permissions:
//! who may see the session but not the project's logs is refused, as Logs refuses them.

use super::rbac;
use crate::cloud_cost_reports::routes::domain_error;
use crate::network_parity::iso_from_ms;
use crate::state::{CoreDomainState, HostLogSessionRecord};
use crate::DomainError;
use chrono::{DateTime, Utc};
use ou_analytics_api::hashed_address::{bind_query_for_hashed_addresses, HashedAddressSignal};
use ou_analytics_api::reads::{count_rows_as, stream_rows_as, CountAsError, RowsAsk};
use ou_config::js;
use ou_db_ch::{parse_datetime_str, SortOrder};
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

const LOGS: &str = "LogItemV3";
const MIB: usize = 1024 * 1024;
/// How far a device's clock may be off: lines are read from this long before the session was
/// asked for to this long after it ended.
const CLOCK_SLACK_MS: i64 = 24 * 60 * 60 * 1000;
/// Logcat's own divider, which a reader of its text skips.
const DIVIDER: &str = "---------";

const NO_LINES_MESSAGE: &str = "This log session has no lines: nobody allowed it on the device. Request another one, and someone at the device can allow it.";

/// The most a file holds.
#[derive(Debug, Clone, Copy)]
struct Limits {
    lines: usize,
    bytes: usize,
}

const LIMITS: Limits = Limits {
    lines: 100_000,
    bytes: 32 * MIB,
};

/// The lines of `session` as a file, as the route answers it.
pub(super) async fn log_session_file(
    state: &CoreDomainState,
    project_id: &str,
    props: &InteractionProps,
    session: &HostLogSessionRecord,
) -> Result<Value, DomainError> {
    let identifier = session.host_identifier.as_deref();
    let (Some(started_at), Some(identifier)) = (
        session.started_at_ms,
        identifier.filter(|identifier| !identifier.is_empty()),
    ) else {
        return Err(DomainError::BadData(NO_LINES_MESSAGE.to_string()));
    };
    let (Some(clickhouse), Some(pool)) = (state.clickhouse.as_deref(), state.store.pg_pool())
    else {
        return Err(DomainError::ServiceUnavailable(
            "A log session's lines are read from ClickHouse, which this OneUptime server has none of."
                .to_string(),
        ));
    };
    let props = rbac::enriched_props(pool, props, project_id).await?;
    let asked_at = session.created_at_ms.unwrap_or(started_at);
    let over_at = session.ended_at_ms.unwrap_or_else(|| state.now_ms());
    let mut query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        (
            "time".to_string(),
            json!({
                "_type": "InBetween",
                "startValue": iso_from_ms(asked_at - CLOCK_SLACK_MS),
                "endValue": iso_from_ms(over_at + CLOCK_SLACK_MS),
            }),
        ),
        (
            "attributes".to_string(),
            json!({
                "resource.host.name": identifier,
                "oneuptime.agent.log_session.id": session.id,
            }),
        ),
    ]);
    // A project that hashes the addresses in its logs keeps a device named by one under its hash.
    bind_query_for_hashed_addresses(
        &mut query,
        Some(pool),
        &state.config.encryption_secret,
        Some(project_id),
        false,
        HashedAddressSignal::Logs,
    )
    .await;
    let ask = RowsAsk {
        table: LOGS,
        query: query.clone(),
        select: &[
            "time",
            "severityText",
            "severityNumber",
            "body",
            "attributes",
        ],
        sort: ("time", SortOrder::Asc),
        // One more than a file holds says that the session has more.
        limit: u32::try_from(LIMITS.lines + 1).unwrap_or(u32::MAX),
    };
    let mut rows = stream_rows_as(clickhouse, pool, &props, ask)
        .await
        .map_err(domain_error)?;
    let mut file = LogcatFile::new(session, LIMITS);
    while let Some(row) = rows
        .next_row()
        .await
        .map_err(|error| domain_error(error.into()))?
    {
        if !file.add(&row) {
            break;
        }
    }
    drop(rows);
    // Counted only for a file that filled up, which says how many lines the session has.
    let total = if file.is_full {
        let count = count_rows_as(clickhouse, pool, &props, LOGS, query, true).await;
        Some(count.map_err(count_error)?)
    } else {
        None
    };
    Ok(file.finish(session, total))
}

fn count_error(error: CountAsError) -> DomainError {
    match error {
        CountAsError::Read(error) => domain_error(error),
        CountAsError::MissingWatchlists(names) => {
            DomainError::BadData(format!("These watchlists were not found: {names:?}."))
        }
    }
}

/// `text` on one line: any run of white space is one space.
fn one_line(text: &str) -> String {
    let words = text
        .split(js::is_whitespace)
        .filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

fn asked_at(session: &HostLogSessionRecord) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(session.created_at_ms?)
}

/// The device as a person names it: its host's name, else the name its agent sends.
fn device_name(session: &HostLogSessionRecord) -> &str {
    [&session.host_name, &session.host_identifier]
        .into_iter()
        .filter_map(|name| name.as_deref().map(js::trim))
        .find(|name| !name.is_empty())
        .unwrap_or_default()
}

/// The file's name: the device's, in the letters every system takes, and when the session was
/// asked for.
fn file_name(session: &HostLogSessionRecord) -> String {
    let mut name = String::new();
    let mut is_in_other = false;
    for letter in device_name(session).chars() {
        let is_kept = letter.is_ascii_alphanumeric() || matches!(letter, '.' | '_' | '-');
        if is_kept {
            name.push(letter);
        } else if !is_in_other {
            name.push('-');
        }
        is_in_other = !is_kept;
    }
    let name = js::utf16_prefix(name.trim_matches(['-', '.']), 60);
    let name = if name.is_empty() { "device" } else { name };
    let when = asked_at(session)
        .map(|at| at.format("-%Y-%m-%d-%H-%M").to_string())
        .unwrap_or_default();
    format!("{name}-log-session{when}.txt")
}

/// What the file's first lines say of the session.
fn head(session: &HostLogSessionRecord) -> String {
    let device = one_line(device_name(session));
    let mut head = format!("{DIVIDER} OneUptime log session {} on {device}", session.id);
    if let Some(person) = &session.requested_by {
        head.push_str(&format!(", requested by {}", one_line(person)));
    }
    if let Some(at) = asked_at(session) {
        head.push_str(&at.format(" on %Y-%m-%d %H:%M UTC").to_string());
    }
    if let Some(note) = &session.note {
        head.push_str(&format!("\n{DIVIDER} Note: {}", one_line(note)));
    }
    let level = match session.minimum_level.as_deref() {
        Some("debug") => "Debug",
        Some("verbose") => "Verbose",
        _ => "Info",
    };
    head.push_str(&format!(
        "\n{DIVIDER} {level} and above, as logcat -v threadtime, times in UTC\n"
    ));
    head
}

fn text_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

/// The whole number `value` starts with, 0 for one that starts with none.
fn whole(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().map_or(0, |number| number as i64),
        Some(Value::String(text)) => js::parse_int_i64(text).unwrap_or(0),
        _ => 0,
    }
}

/// The priority letter Logcat writes for a line's severity.
fn priority_of(line: &Value) -> char {
    match whole(line.get("severityNumber")) {
        1..=4 => return 'V',
        5..=8 => return 'D',
        9..=12 => return 'I',
        13..=16 => return 'W',
        17..=20 => return 'E',
        21..=24 => return 'F',
        _ => {}
    }
    match js::trim(text_of(line.get("severityText")))
        .to_lowercase()
        .as_str()
    {
        "trace" | "verbose" => 'V',
        "debug" => 'D',
        "warning" | "warn" => 'W',
        "error" => 'E',
        "fatal" | "assert" => 'F',
        _ => 'I',
    }
}

fn attribute<'a>(line: &'a Value, key: &str) -> Option<&'a Value> {
    line.get("attributes")?.get(key)
}

/// What each line of a message starts with, or `None` for a line with no time: no device sent it.
fn prefix_of(line: &Value) -> Option<String> {
    let at = parse_datetime_str(text_of(line.get("time"))).ok()?;
    let tag = text_of(attribute(line, "android.log.tag"));
    let padding = " ".repeat(8usize.saturating_sub(js::utf16_len(tag)));
    Some(format!(
        "{} {:>5} {:>5} {} {tag}{padding}: ",
        at.format("%m-%d %H:%M:%S%.3f"),
        whole(attribute(line, "process.pid")),
        whole(attribute(line, "thread.id")),
        priority_of(line),
    ))
}

/// The file, as its lines are added in their order.
struct LogcatFile {
    content: String,
    limits: Limits,
    /// The buffers (`main`, `crash`, ...) a line of which is in the file.
    buffers: HashSet<String>,
    lines: usize,
    /// Whether a line was refused: the file holds all it can.
    is_full: bool,
}

impl LogcatFile {
    fn new(session: &HostLogSessionRecord, limits: Limits) -> Self {
        Self {
            content: head(session),
            limits,
            buffers: HashSet::new(),
            lines: 0,
            is_full: false,
        }
    }

    /// Adds a line of the session. False once the file is full: the line was not added, and the
    /// caller stops reading.
    fn add(&mut self, line: &Value) -> bool {
        if self.is_full {
            return false;
        }
        let Some(prefix) = prefix_of(line) else {
            return true;
        };
        if self.lines >= self.limits.lines {
            self.is_full = true;
            return false;
        }
        let end = self.content.len();
        let buffer = js::trim(text_of(attribute(line, "android.log.buffer")));
        let is_new_buffer = !buffer.is_empty() && !self.buffers.contains(buffer);
        if is_new_buffer {
            let divider = format!("{DIVIDER} beginning of {buffer}\n");
            self.content.push_str(&divider);
        }
        let message = text_of(line.get("body"))
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        for part in message.split('\n') {
            self.content.push_str(&prefix);
            self.content.push_str(part);
            self.content.push('\n');
        }
        if self.content.len() > self.limits.bytes {
            self.content.truncate(end);
            self.is_full = true;
            return false;
        }
        if is_new_buffer {
            self.buffers.insert(buffer.to_string());
        }
        self.lines += 1;
        true
    }

    /// The file as the route answers it. `total`, when known, is how many lines the session has:
    /// a file that holds fewer says so at its end.
    fn finish(mut self, session: &HostLogSessionRecord, total: Option<u64>) -> Value {
        let more = total.filter(|total| *total > self.lines as u64);
        let is_truncated = self.is_full || more.is_some();
        if is_truncated {
            let of = more.map(|total| format!(" of {total}")).unwrap_or_default();
            self.content.push_str(&format!(
                "{DIVIDER} OneUptime: the first {} lines{of}. A file holds at most {} lines and {} MB; read the rest in Logs.\n",
                self.lines,
                self.limits.lines,
                (self.limits.bytes + MIB / 2) / MIB,
            ));
        } else if self.lines == 0 {
            let none = format!("{DIVIDER} OneUptime: no lines from this session yet.\n");
            self.content.push_str(&none);
        }
        json!({
            "fileName": file_name(session),
            "content": self.content,
            "lineCount": self.lines,
            "isTruncated": is_truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn session_of(header: &Value) -> Result<HostLogSessionRecord, Box<dyn std::error::Error>> {
        let text = |key: &str| header.get(key).and_then(Value::as_str).map(str::to_string);
        Ok(HostLogSessionRecord {
            id: text("sessionId").ok_or("sessionId")?,
            host_name: text("deviceName"),
            requested_by: text("requestedBy"),
            created_at_ms: match text("requestedAt") {
                Some(at) => Some(parse_datetime_str(&at)?.timestamp_millis()),
                None => None,
            },
            note: text("note"),
            minimum_level: text("minimumLevel"),
            ..Default::default()
        })
    }

    /// Each file of the fixture is written letter by letter as Node wrote it.
    #[test]
    fn a_sessions_lines_are_the_file_node_wrote_of_them() -> TestResult {
        let files: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/node_log_session_files.json"
        ))?;
        assert_eq!(files.len(), 18);
        for case in files {
            let session = session_of(&case["header"])?;
            let limit = |key: &str, most: usize| {
                case["limits"][key]
                    .as_u64()
                    .and_then(|limit| usize::try_from(limit).ok())
                    .unwrap_or(most)
            };
            let limits = Limits {
                lines: limit("maxLines", LIMITS.lines),
                bytes: limit("maxBytes", LIMITS.bytes),
            };
            let mut file = LogcatFile::new(&session, limits);
            let lines = case["lines"].as_array().ok_or("lines")?;
            let added: Vec<bool> = lines.iter().map(|line| file.add(line)).collect();
            assert_eq!(json!(added), case["added"], "{}", case["name"]);
            let file = file.finish(&session, case["total"].as_u64());
            assert_eq!(file, case["node"], "{}", case["name"]);
        }
        Ok(())
    }
}
