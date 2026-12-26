//! Every service of a Docker Compose install against its container, as
//! `npm run doctor` checks them (Scripts/Install/Doctor.js's
//! `serviceFindings`, `waitingServicesOf` and `withWaitingServices`): a
//! service with no container, one that stopped, keeps restarting, was killed
//! for its memory, fails its health check or is still starting, each with
//! the last lines of its log; and, when one fails, the services that wait
//! for it named in its finding rather than as failures of their own.
//!
//! What a bundled probe's log says of a receiver port another program holds
//! (ProbeReceiverPorts.js) is said in the fix. A service that is starting, or
//! fails its health check, while its log says it waits for a datastore or
//! applies a migration is said so (DatastoreWaitLine.js, MigrationProgress.js,
//! #14924): the lines the server logs as it starts. Its heap limit
//! (`heapOutOfMemoryHint`) is not read, as the Rust services print none.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::finding::{Finding, Level};
use crate::compose::{compose, words};
use crate::console::listed;
use crate::runner::{Command, Runner};
use crate::settings::{Environment, Settings};

/// How long one command of the doctor may take (`COMMAND_TIMEOUT_MS`).
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// How many lines of a service's log a finding shows (`LOG_LINES`).
const LOG_LINES: usize = 12;
/// How far back a finding looks for the line that says what failed (`ERROR_SEARCH_LINES`).
const ERROR_SEARCH_LINES: usize = 200;
/// How many frames of a stack trace a finding shows (`STACK_FRAMES_SHOWN`).
const STACK_FRAMES_SHOWN: usize = 3;
/// The low-RAM profile's overlay (`LOW_RAM_OVERRIDE`).
const LOW_RAM_OVERRIDE: &str = "docker-compose.low-ram.yml";
/// What the low-RAM profile runs (`WHAT_IT_RUNS`).
const LOW_RAM_RUNS: &str =
    "monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry";
/// The settings that turn the low-RAM profile on (`TURN_ON`).
const LOW_RAM_TURN_ON: &str =
    "ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages";

/// `containersOf`: the containers `docker compose ps --all --format json`
/// lists, one JSON object a line (Compose 2.21 and later) or one array.
pub fn containers_of(output: &str) -> Vec<Value> {
    let text = output.trim();
    if text.is_empty() {
        return Vec::new();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(list)) => list,
        Ok(one) => vec![one],
        Err(_) => text
            .split('\n')
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|entry| !entry.is_null())
            .collect(),
    }
}

/// `readableLogLine` (LogLineText.js): a JSON log line (`LOG_FORMAT=json`)
/// as the text format prints it, its time, level, reference and message;
/// any other line as it is.
pub fn readable_log_line(line: &str) -> String {
    if !line.starts_with('{') {
        return line.to_string();
    }
    let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
        return line.to_string();
    };
    let Some(message) = record.get("message").and_then(Value::as_str) else {
        return line.to_string();
    };
    let mut parts: Vec<String> = ["time", "level"]
        .iter()
        .filter_map(|field| record.get(*field).and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(reference) = record
        .get("reference")
        .and_then(Value::as_str)
        .filter(|reference| !reference.is_empty())
    {
        parts.push(format!("[ref {reference}]"));
    }
    parts.push(message.to_string());
    parts.join(" ")
}

/// `logLinesOf`: a log's last `limit` lines, without Compose's
/// `service-1  | ` prefix, read as people read them, the blank ones left out.
pub fn log_lines_of(output: &str, limit: usize) -> Vec<String> {
    let lines: Vec<String> = output
        .split('\n')
        .map(|line| {
            let text = match line.find(" | ") {
                Some(bar) if line[..bar].encode_utf16().count() < 60 => &line[bar + 3..],
                _ => line,
            };
            readable_log_line(text.trim_end())
        })
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(limit);
    lines[start..].to_vec()
}

/// `STACK_FRAME_LINE`: a line of a stack trace, `^\s+at\s`.
pub fn is_stack_frame(line: &str) -> bool {
    let rest = line.trim_start();
    rest.len() < line.len() && rest.starts_with("at") && rest[2..].starts_with(char::is_whitespace)
}

/// `ERROR_LINE`: a line that reports an error,
/// `\b(error|fatal|exception|panic|failed|unhandled)\b`, case aside.
pub fn is_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    [
        "error",
        "fatal",
        "exception",
        "panic",
        "failed",
        "unhandled",
    ]
    .iter()
    .any(|word| {
        lower.match_indices(word).any(|(at, _)| {
            let after = at + word.len();
            (at == 0 || !is_word(bytes[at - 1])) && (after >= bytes.len() || !is_word(bytes[after]))
        })
    })
}

/// `withFewerFramesOf`: each run of stack frames cut to its first three,
/// and a line that says how many more there were.
pub fn with_fewer_frames_of(lines: &[String]) -> Vec<String> {
    let mut shown = Vec::new();
    let mut frames = 0;
    let mut hidden = 0;
    let say_hidden = |shown: &mut Vec<String>, hidden: &mut usize| {
        if *hidden > 0 {
            shown.push(format!(
                "    ... {hidden} more {}",
                if *hidden == 1 { "frame" } else { "frames" }
            ));
            *hidden = 0;
        }
    };
    for line in lines {
        if is_stack_frame(line) {
            frames += 1;
            if frames <= STACK_FRAMES_SHOWN {
                shown.push(line.clone());
            } else {
                hidden += 1;
            }
        } else {
            say_hidden(&mut shown, &mut hidden);
            frames = 0;
            shown.push(line.clone());
        }
    }
    say_hidden(&mut shown, &mut hidden);
    shown
}

/// `logDetailsOf`: what a finding shows of a service's last lines: the last
/// twelve, stack traces cut short, and before them, when they do not show
/// it, the last line that says what failed and the two after it.
pub fn log_details_of(lines: &[String]) -> Vec<String> {
    let shown = with_fewer_frames_of(lines);
    let tail_start = shown.len().saturating_sub(LOG_LINES);
    let error_at = shown
        .iter()
        .rposition(|line| is_error_line(line) && !is_stack_frame(line));
    match error_at {
        None => shown[tail_start..].to_vec(),
        Some(at) if at >= tail_start => shown[tail_start..].to_vec(),
        Some(at) if at + 3 >= tail_start => shown[at..].to_vec(),
        Some(at) => {
            let mut details = shown[at..at + 3].to_vec();
            details.push("...".to_string());
            details.extend_from_slice(&shown[tail_start..]);
            details
        }
    }
}

/// A text field of a container as `docker compose ps` lists it.
fn field<'a>(container: &'a Value, name: &str) -> &'a str {
    container
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Whether Docker says the kernel killed the container for its memory.
fn is_oom_killed(container: &Value) -> bool {
    match container.get("OOMKilled") {
        Some(Value::Bool(killed)) => *killed,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// `isOnIn` (LowRamProfile.js): whether config.env turns the low-RAM profile
/// on, by `ONEUPTIME_COMPOSE_OVERLAY` or by naming its overlay in `COMPOSE_FILE`.
fn is_low_ram_on(settings: &Settings) -> bool {
    let separator = Some(settings.trimmed("COMPOSE_PATH_SEPARATOR"))
        .filter(|separator| !separator.is_empty())
        .unwrap_or_else(|| ":".to_string());
    settings.trimmed("ONEUPTIME_COMPOSE_OVERLAY") == "low-ram"
        || settings
            .get("COMPOSE_FILE")
            .unwrap_or_default()
            .split(separator.as_str())
            .any(|file| file.trim().replace('\\', "/").rsplit('/').next() == Some(LOW_RAM_OVERRIDE))
}

/// `outOfMemoryAdvice` (LowRamProfile.js): what to do for a container the
/// kernel killed for its memory.
pub fn out_of_memory_advice(settings: &Settings) -> String {
    if is_low_ram_on(settings) {
        "Give Docker more RAM. The low-RAM profile is on, and holds each container to a memory limit of its own: to raise this one's, set its mem_limit in docker-compose.override.yml, which npm start reads after the profile, then run npm start.".to_string()
    } else {
        format!("Give Docker more RAM, or turn on the low-RAM profile, which runs {LOW_RAM_RUNS}: set {LOW_RAM_TURN_ON} in config.env, then run npm start.")
    }
}

/// A receiver of the bundled probes (`PROBE_RECEIVERS`): what its log says
/// when it cannot open a port, its port settings with their defaults, and
/// the setting that turns it off.
struct ProbeReceiver {
    name: &'static str,
    /// The start of the Node probe's line, before ` <port> (<code>)`.
    node_line: &'static [&'static str],
    /// What the Rust probe's line holds, lower case.
    rust_line: &'static str,
    ports: &'static [(&'static str, u16)],
    enabled_setting: &'static str,
    zero_closes_one: bool,
}

const PROBE_RECEIVERS: [ProbeReceiver; 3] = [
    ProbeReceiver {
        name: "syslog receiver",
        node_line: &[
            "Syslog receiver could not bind UDP port ",
            "Syslog receiver could not listen on TCP port ",
        ],
        rust_line: "syslog receiver could not bind udp/tcp port",
        ports: &[("SYSLOG_RECEIVER_PORT", 5140)],
        enabled_setting: "SYSLOG_RECEIVER_ENABLED",
        zero_closes_one: false,
    },
    ProbeReceiver {
        name: "flow collector",
        node_line: &["Flow collector could not bind UDP port "],
        rust_line: "netflow collector could not bind udp port",
        ports: &[
            ("NETFLOW_RECEIVER_PORT", 2055),
            ("IPFIX_RECEIVER_PORT", 4739),
            ("SFLOW_RECEIVER_PORT", 6343),
        ],
        enabled_setting: "NETFLOW_RECEIVER_ENABLED",
        zero_closes_one: true,
    },
    ProbeReceiver {
        name: "SNMP trap receiver",
        node_line: &["SNMP trap receiver could not bind UDP port "],
        rust_line: "snmp trap receiver could not bind udp port",
        ports: &[("SNMP_TRAP_RECEIVER_PORT", 162)],
        enabled_setting: "SNMP_TRAP_RECEIVER_ENABLED",
        zero_closes_one: false,
    },
];

/// The leading digits of `text`, as a port: at most five of them.
fn port_at_start(text: &str) -> Option<(u16, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 5 {
        return None;
    }
    Some((text[..digits].parse().ok()?, &text[digits..]))
}

/// The Node probe's `<start><port> (<code>)`: the port and the code.
fn node_receiver_failure<'a>(line: &'a str, start: &str) -> Option<(u16, &'a str)> {
    let at = line.find(start)?;
    let (port, rest) = port_at_start(&line[at + start.len()..])?;
    let code = rest.strip_prefix(" (")?;
    let end = code.find(')')?;
    let code = &code[..end];
    (!code.is_empty() && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then_some((port, code))
}

/// The Rust probe's `bind_addr=<address>:<port>` (`RUST_BIND_ADDR`).
fn rust_bind_port(line: &str) -> Option<u16> {
    line.match_indices("bind_addr=").find_map(|(at, _)| {
        if at > 0 && line.as_bytes()[at - 1].is_ascii_alphanumeric() {
            return None;
        }
        let rest = &line[at + "bind_addr=".len()..];
        let address = rest.split(char::is_whitespace).next().unwrap_or_default();
        let colon = address.rfind(':')?;
        let (port, after) = port_at_start(&address[colon + 1..])?;
        (after.is_empty() || !after.as_bytes()[0].is_ascii_alphanumeric()).then_some(port)
    })
}

/// `RUST_ADDR_IN_USE`: the Rust probe says the port is held.
fn says_address_in_use(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("address already in use")
        || lower.contains("eaddrinuse")
        || lower.contains("os error 98")
}

/// `NODE_PORT_IN_USE_LINE`: Node's own `EADDRINUSE ... :<port>`, the port last.
fn node_port_in_use(line: &str) -> Option<u16> {
    let at = line.find("EADDRINUSE")?;
    let rest = &line[at..];
    rest.rmatch_indices(':').find_map(|(colon, _)| {
        let (port, after) = port_at_start(&rest[colon + 1..])?;
        (after.is_empty() || !after.as_bytes()[0].is_ascii_alphanumeric()).then_some(port)
    })
}

/// `probeReceiverPortHint` (ProbeReceiverPorts.js): what to change when a
/// bundled probe's last lines say another program holds the port one of its
/// receivers listens on, or `""` when they do not.
pub fn probe_receiver_port_hint(service: &str, lines: &[String], settings: &Settings) -> String {
    let Some(number) = service
        .strip_prefix("probe-")
        .filter(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    else {
        return String::new();
    };
    let prefix = format!("GLOBAL_PROBE_{number}");
    let port_of = |setting: &str, default: u16| {
        let value = settings.trimmed(&format!("{prefix}_{setting}"));
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            value.parse::<u64>().ok()
        } else {
            Some(u64::from(default))
        }
    };
    let mut said: HashSet<String> = HashSet::new();
    let mut hint = String::new();
    let mut add = |receiver: &ProbeReceiver, port: u16| {
        if !said.insert(format!("{}:{port}", receiver.name)) {
            return;
        }
        let holding: Vec<&str> = receiver
            .ports
            .iter()
            .filter(|(setting, default)| port_of(setting, *default) == Some(u64::from(port)))
            .map(|(setting, _)| *setting)
            .collect();
        let settings_of_port: Vec<&str> = if holding.is_empty() {
            receiver.ports.iter().map(|(setting, _)| *setting).collect()
        } else {
            holding
        };
        let move_to = settings_of_port
            .iter()
            .map(|setting| format!("{prefix}_{setting}"))
            .collect::<Vec<_>>()
            .join(" or ");
        let close = if receiver.zero_closes_one {
            ", or to 0 to close it"
        } else {
            ""
        };
        hint.push_str(&format!(
            " Another program on this server holds port {port}, where {service}'s {} listens: set {move_to} in config.env to a free port above 1024{close}, or {prefix}_{}=false to turn the {} off, then run npm start.",
            receiver.name, receiver.enabled_setting, receiver.name
        ));
    };
    for line in lines {
        let mut matched = false;
        for receiver in &PROBE_RECEIVERS {
            if let Some((port, code)) = receiver
                .node_line
                .iter()
                .find_map(|start| node_receiver_failure(line, start))
            {
                matched = true;
                if code == "EADDRINUSE" {
                    add(receiver, port);
                }
            } else if line.to_ascii_lowercase().contains(receiver.rust_line) {
                matched = true;
                if let Some(port) = rust_bind_port(line).filter(|_| says_address_in_use(line)) {
                    add(receiver, port);
                }
            }
        }
        if matched {
            continue;
        }
        if let Some(port) = node_port_in_use(line) {
            if let Some(receiver) = PROBE_RECEIVERS.iter().find(|receiver| {
                receiver
                    .ports
                    .iter()
                    .any(|(setting, default)| port_of(setting, *default) == Some(u64::from(port)))
            }) {
                add(receiver, port);
            }
        }
    }
    hint
}

fn service_finding(
    id: &str,
    service: &str,
    level: Level,
    message: String,
    fix: String,
    details: Vec<String>,
) -> Finding {
    let mut entry = Finding::new(id, level, message, Some(fix));
    entry.component = Some(service.to_string());
    entry.details = details;
    entry
}

/// The datastores the app waits for as it starts, each with the Docker
/// Compose service it runs as when it is bundled (`DATASTORE_SERVICES`).
const DATASTORE_SERVICES: [(&str, &str); 3] = [
    ("PostgreSQL", "postgres"),
    ("Valkey", "valkey"),
    ("ClickHouse", "clickhouse"),
];

/// What a service's log says of the datastore it waits for, as the server
/// logs it each round while it starts (`datastoreWaitOf`, #12920):
///
/// ```text
/// Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: ...). Trying again in 20 s.
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatastoreWait {
    /// PostgreSQL, Valkey or ClickHouse.
    pub datastore: String,
    /// Where it is looked for: `postgres:5432`.
    pub address: String,
    /// Why it did not answer: never holds ". ".
    pub cause: String,
    /// What to check, a sentence starting "Check", or "".
    pub check: String,
    /// When it is tried again.
    pub retry_seconds: u64,
}

/// `" Trying again in <seconds> s."` at the start of `text`: the seconds.
fn trying_again_in(text: &str) -> Option<u64> {
    let rest = text.strip_prefix(" Trying again in ")?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || !rest[digits..].starts_with(" s.") {
        return None;
    }
    Some(rest[..digits].parse().unwrap_or(u64::MAX))
}

/// Past a cause's end: `(?: (Check .+?\.))? Trying again in (\d+) s\.`,
/// the check tried first and shortest first: the check, and the seconds.
fn check_and_retry(after_cause: &str) -> Option<(String, u64)> {
    if let Some(check) = after_cause
        .strip_prefix(' ')
        .filter(|text| text.starts_with("Check "))
    {
        let shortest = "Check ".len() + 1;
        for (dot, _) in check.match_indices('.').filter(|(dot, _)| *dot >= shortest) {
            if let Some(seconds) = trying_again_in(&check[dot + 1..]) {
                return Some((check[..=dot].to_string(), seconds));
            }
        }
    }
    trying_again_in(after_cause).map(|seconds| (String::new(), seconds))
}

/// `DATASTORE_WAIT_LINE` found in `line` as JavaScript's `match` finds it:
/// `/Waiting for (PostgreSQL|Valkey|ClickHouse) at (\S+): (.+?)\.(?: (Check
/// .+?\.))? Trying again in (\d+) s\./`, anywhere in it, so a time or a
/// level before it does not hide it.
fn datastore_wait_in(line: &str) -> Option<DatastoreWait> {
    for (start, said) in line.match_indices("Waiting for ") {
        let rest = &line[start + said.len()..];
        let Some((datastore, after)) = DATASTORE_SERVICES.iter().find_map(|(datastore, _)| {
            rest.strip_prefix(datastore)
                .and_then(|after| after.strip_prefix(" at "))
                .map(|after| (*datastore, after))
        }) else {
            continue;
        };
        // `(\S+): `: the address is all that is no space up to a ": ".
        let run_end = after.find(char::is_whitespace).unwrap_or(after.len());
        let (Some(address), Some(tail)) = (
            after[..run_end]
                .strip_suffix(':')
                .filter(|address| !address.is_empty()),
            after[run_end..].strip_prefix(' '),
        ) else {
            continue;
        };
        // `(.+?)\.`: the shortest cause after which the rest is said.
        for (dot, _) in tail.match_indices('.').filter(|(dot, _)| *dot > 0) {
            if let Some((check, retry_seconds)) = check_and_retry(&tail[dot + 1..]) {
                return Some(DatastoreWait {
                    datastore: datastore.to_string(),
                    address: address.to_string(),
                    cause: tail[..dot].to_string(),
                    check,
                    retry_seconds,
                });
            }
        }
    }
    None
}

/// `datastoreWaitOf`: the last line of `lines` that says the service waits
/// for a datastore, read; none when no line says so.
pub fn datastore_wait_of(lines: &[String]) -> Option<DatastoreWait> {
    lines.iter().rev().find_map(|line| datastore_wait_in(line))
}

/// `linesSinceDatastoreWait`: the lines after the last one that says the
/// service waits for a datastore, or all of them when none does. The app
/// applies its migrations once connected to PostgreSQL, so a migration said
/// before its last wait was cut short, and the wait is what it does now.
pub fn lines_since_datastore_wait(lines: &[String]) -> &[String] {
    match lines
        .iter()
        .rposition(|line| datastore_wait_in(line).is_some())
    {
        Some(at) => &lines[at + 1..],
        None => lines,
    }
}

/// `composeCheckOf`: what to check as it reads where OneUptime runs with
/// Docker Compose, the Helm chart's values (` (Helm: ...)`) left out.
pub fn compose_check_of(check: &str) -> String {
    const HELM: &str = " (Helm: ";
    let mut read = String::with_capacity(check.len());
    let mut rest = check;
    while let Some(start) = rest.find(HELM) {
        let Some(length) = rest[start + HELM.len()..].find(')') else {
            break;
        };
        read.push_str(&rest[..start]);
        rest = &rest[start + HELM.len() + length + 1..];
    }
    read.push_str(rest);
    read
}

/// `datastoreWaitFindingOf`: the finding of a service whose log says it
/// waits for a datastore - which one, why, and what to check - at `level`:
/// fix for one that fails its health check, worth a look for one still
/// starting. None when its log says no such thing.
fn datastore_wait_finding_of(service: &str, lines: &[String], level: Level) -> Option<Finding> {
    let wait = datastore_wait_of(lines)?;
    let bundled = DATASTORE_SERVICES
        .iter()
        .find(|(datastore, _)| *datastore == wait.datastore)
        .map_or("", |(_, bundled)| *bundled);
    let check = compose_check_of(&wait.check);
    let own_log = format!("{}'s own log: npm run logs -- {bundled}.", wait.datastore);
    let fix = if check.is_empty() {
        format!("Wait a minute, then run npm run doctor again. {own_log}")
    } else {
        format!("{check} Then run npm start. {own_log}")
    };
    Some(service_finding(
        "service-waiting-for-datastore",
        service,
        level,
        format!(
            "The {service} service is waiting for {} at {}: {}. Its last lines:",
            wait.datastore, wait.address, wait.cause
        ),
        fix,
        lines.to_vec(),
    ))
}

/// A database migration in progress, read from a service's last lines
/// (`migrationInProgressOf`, #12884).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationInProgress {
    /// schema, data or startup.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// `" (3 of 12)"`, or "".
    pub place: String,
    /// Whether the last line said of it is that it waits for a lock.
    pub waits_for_lock: bool,
}

/// What a run that failed says after its last migration line
/// (`MIGRATION_FAILED`).
const MIGRATION_FAILED: [&str; 4] = [
    "Migration Failed",
    "could not get its locks",
    "halting the migration chain",
    "Database Connection Failed",
];

/// A word's character, as a JavaScript `\b` tells one.
fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `" (3)"` or `" (3 of 12)"` at the start of `text`, or "".
fn place_at(text: &str) -> &str {
    let digits =
        |from: &str| from.len() - from.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let Some(inner) = text.strip_prefix(" (") else {
        return "";
    };
    let first = digits(inner);
    if first == 0 {
        return "";
    }
    let mut end = 2 + first;
    if let Some(of) = inner[first..].strip_prefix(" of ") {
        let second = digits(of);
        if second > 0 {
            end += " of ".len() + second;
        }
    }
    if text[end..].starts_with(')') {
        &text[..=end]
    } else {
        ""
    }
}

/// `MIGRATION_LINE` found in `line`: `/\b(Applying|Still applying|Applied)
/// (schema|data|startup) migration ([A-Za-z0-9_$:-]+)( \(\d+(?: of
/// \d+)?\))?/`, anywhere in it - whether it is done, its kind, name and place.
fn migration_line_in(line: &str) -> Option<(bool, &str, &str, &str)> {
    let bytes = line.as_bytes();
    let mut starts: Vec<(usize, &str)> = ["Applying", "Still applying", "Applied"]
        .iter()
        .flat_map(|verb| line.match_indices(*verb))
        .collect();
    starts.sort_unstable();
    starts.into_iter().find_map(|(at, verb)| {
        if at > 0 && is_word_byte(bytes[at - 1]) {
            return None;
        }
        let rest = line[at + verb.len()..].strip_prefix(' ')?;
        let kind = ["schema", "data", "startup"]
            .into_iter()
            .find(|kind| rest.starts_with(kind))?;
        let rest = rest[kind.len()..].strip_prefix(" migration ")?;
        let name_length = rest.len()
            - rest
                .trim_start_matches(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '-' | ':')
                })
                .len();
        if name_length == 0 {
            return None;
        }
        let place = place_at(&rest[name_length..]);
        Some((verb == "Applied", kind, &rest[..name_length], place))
    })
}

/// `migrationInProgressOf`: the migration in progress in these lines - one
/// started or still running, not done since, and no failure said after it -
/// or none.
pub fn migration_in_progress_of(lines: &[String]) -> Option<MigrationInProgress> {
    let mut last: Option<(bool, MigrationInProgress)> = None;
    let mut failed_since = false;
    for line in lines {
        if let Some((is_done, kind, name, place)) = migration_line_in(line) {
            last = Some((
                is_done,
                MigrationInProgress {
                    kind: kind.to_string(),
                    name: name.to_string(),
                    place: place.to_string(),
                    waits_for_lock: line.contains("so far: waiting for a lock"),
                },
            ));
            failed_since = false;
            continue;
        }
        if last.is_some() && MIGRATION_FAILED.iter().any(|failed| line.contains(failed)) {
            failed_since = true;
        }
    }
    match last {
        Some((false, progress)) if !failed_since => Some(progress),
        _ => None,
    }
}

/// `migrationInProgressFinding`: what the doctor says of a service starting,
/// or failing its health check, while a migration is in progress: busy, not
/// hung, and restarting it starts the migration over. None when none is.
fn migration_in_progress_finding(service: &str, lines: &[String]) -> Option<Finding> {
    let progress = migration_in_progress_of(lines)?;
    let lock = if progress.waits_for_lock {
        " It is waiting for a lock: its last line names the session that holds it, such as a psql or a backup left open in a transaction. Ending that session lets the migration go on."
    } else {
        ""
    };
    Some(service_finding(
        "service-migrating",
        service,
        Level::Warn,
        format!(
            "The {service} service is applying {} migration {}{}, and answers once the migrations are done. Its last lines:",
            progress.kind, progress.name, progress.place
        ),
        format!(
            "Let it finish: stopping or restarting {service} now rolls this migration back, and the next start runs it again from the beginning.{lock} Run npm run doctor again in a minute."
        ),
        lines.to_vec(),
    ))
}

/// `serviceFindings`: every service of the install (`docker compose config
/// --services`) against its container, with the last lines of the log
/// (`logs_of`, read once a service) of each that is not running well.
pub fn service_findings(
    services: &[String],
    containers: &[Value],
    logs_of: &mut dyn FnMut(&str) -> Vec<String>,
    settings: &Settings,
) -> Vec<Finding> {
    let mut read: HashMap<String, Vec<String>> = HashMap::new();
    let mut logs_once = |service: &str| -> Vec<String> {
        read.entry(service.to_string())
            .or_insert_with(|| logs_of(service))
            .clone()
    };
    let mut findings = Vec::new();
    let mut healthy: Vec<&str> = Vec::new();
    for service in services {
        let service = service.as_str();
        let Some(container) = containers
            .iter()
            .find(|entry| field(entry, "Service") == service)
        else {
            findings.push(service_finding(
                "service-no-container",
                service,
                Level::Fix,
                format!("The {service} service is not running: it has no container."),
                "Run npm start to start every service.".to_string(),
                Vec::new(),
            ));
            continue;
        };
        let log_fix = format!("Read the lines above. For more, run npm run logs -- {service}.");
        let state = field(container, "State").to_lowercase();
        let health = field(container, "Health").to_lowercase();
        let not_ready = state == "running" && (health == "unhealthy" || health == "starting");
        if is_oom_killed(container) && state != "running" {
            findings.push(service_finding(
                "service-oom-killed",
                service,
                Level::Fix,
                format!("The {service} service was killed by the out-of-memory killer (OOMKilled). Its last lines:"),
                out_of_memory_advice(settings),
                logs_once(service),
            ));
        } else if state == "restarting" {
            let lines = logs_once(service);
            let hint = probe_receiver_port_hint(service, &lines, settings);
            findings.push(service_finding(
                "service-restarting",
                service,
                Level::Fix,
                format!(
                    "The {service} service keeps restarting, so it never stays up. Its last lines:"
                ),
                format!("{log_fix}{hint}"),
                lines,
            ));
        } else if state != "running" {
            let lines = logs_once(service);
            let hint = probe_receiver_port_hint(service, &lines, settings);
            // As Number() reads it: nothing given is no number, null or "" is 0.
            let exit_code = container.get("ExitCode").and_then(|code| match code {
                Value::Number(number) => number.as_f64(),
                Value::Null => Some(0.0),
                Value::String(text) if text.trim().is_empty() => Some(0.0),
                Value::String(text) => text.trim().parse::<f64>().ok(),
                _ => None,
            });
            let how = match exit_code.filter(|code| code.is_finite()) {
                Some(code) if state == "exited" => format!(" (exit code {code})"),
                _ if !state.is_empty() => format!(" ({state})"),
                _ => String::new(),
            };
            findings.push(service_finding(
                "service-stopped",
                service,
                Level::Fix,
                format!("The {service} service stopped{how}. Its last lines:"),
                format!("{log_fix} Then run npm start to start it again.{hint}"),
                lines,
            ));
        } else if let Some(migrating) = not_ready
            .then(|| logs_once(service))
            .filter(|lines| migration_in_progress_of(lines_since_datastore_wait(lines)).is_some())
            .and_then(|lines| migration_in_progress_finding(service, &lines))
        {
            // Busy with a migration, not hung: restarting it would start it over. Only one
            // said since its last wait for a datastore: one said before was cut short.
            findings.push(migrating);
        } else if let Some(waiting) = not_ready.then(|| logs_once(service)).and_then(|lines| {
            let level = if health == "unhealthy" {
                Level::Fix
            } else {
                Level::Warn
            };
            datastore_wait_finding_of(service, &lines, level)
        }) {
            // Waiting for PostgreSQL, Valkey or ClickHouse: which one, why, and what to check.
            findings.push(waiting);
        } else if health == "unhealthy" {
            let lines = logs_once(service);
            let hint = probe_receiver_port_hint(service, &lines, settings);
            findings.push(service_finding(
                "service-unhealthy",
                service,
                Level::Fix,
                format!("The {service} service runs, but fails its health check. Its last lines:"),
                format!("{log_fix}{hint}"),
                lines,
            ));
        } else if health == "starting" {
            findings.push(service_finding(
                "service-starting",
                service,
                Level::Warn,
                format!("The {service} service is still starting."),
                "Wait a minute, then run npm run doctor again.".to_string(),
                Vec::new(),
            ));
        } else {
            healthy.push(service);
        }
    }
    if !healthy.is_empty() && healthy.len() == services.len() {
        findings.push(Finding::ok(
            "services-running",
            format!("Every service is running: {}.", healthy.join(", ")),
        ));
    }
    findings
}

/// `dependsOnOf`: what each service depends on (`depends_on`), from
/// `docker compose config --format json`; empty when it says nothing.
pub fn depends_on_of(output: &str) -> HashMap<String, Vec<String>> {
    let Ok(config) = serde_json::from_str::<Value>(output) else {
        return HashMap::new();
    };
    config
        .get("services")
        .and_then(Value::as_object)
        .map(|services| {
            services
                .iter()
                .map(|(service, rendered)| {
                    let given = rendered.get("depends_on");
                    let names = match given {
                        Some(Value::Array(list)) => list
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect(),
                        Some(Value::Object(map)) => map.keys().cloned().collect(),
                        _ => Vec::new(),
                    };
                    (service.clone(), names)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// How a service is, for who waits for whom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Condition {
    Waiting,
    Up,
    Failing,
}

/// `waitingServicesOf`: the services that wait for one that fails, by the
/// one they wait for, in the order they were found. Compose starts a service
/// only once those it depends on are healthy, so one left created, or with no
/// container, behind one that fails is no fault of its own.
/// `read_depends_on` is asked only when one waits while another fails.
pub fn waiting_services_of(
    services: &[String],
    containers: &[Value],
    read_depends_on: &mut dyn FnMut() -> HashMap<String, Vec<String>>,
) -> Vec<(String, Vec<String>)> {
    let condition_of = |service: &str| {
        let Some(container) = containers
            .iter()
            .find(|entry| field(entry, "Service") == service)
        else {
            return Condition::Waiting;
        };
        let state = field(container, "State").to_lowercase();
        let health = field(container, "Health").to_lowercase();
        if state == "created" {
            Condition::Waiting
        } else if state == "running" && health != "unhealthy" && health != "starting" {
            Condition::Up
        } else {
            Condition::Failing
        }
    };
    let conditions: HashMap<&str, Condition> = services
        .iter()
        .map(|service| (service.as_str(), condition_of(service)))
        .collect();
    let has = |wanted: Condition| conditions.values().any(|condition| *condition == wanted);
    if !has(Condition::Waiting) || !has(Condition::Failing) {
        return Vec::new();
    }
    let depends_on = read_depends_on();
    fn failing_of(
        service: &str,
        seen: &mut Vec<String>,
        depends_on: &HashMap<String, Vec<String>>,
        conditions: &HashMap<&str, Condition>,
    ) -> Option<String> {
        for dependency in depends_on.get(service).map_or(&[][..], Vec::as_slice) {
            if seen.contains(dependency) {
                continue;
            }
            match conditions.get(dependency.as_str()) {
                Some(Condition::Failing) => return Some(dependency.clone()),
                Some(Condition::Waiting) => {
                    seen.push(dependency.clone());
                    let failing = failing_of(dependency, seen, depends_on, conditions);
                    seen.pop();
                    if failing.is_some() {
                        return failing;
                    }
                }
                _ => {}
            }
        }
        None
    }
    let mut waiting: Vec<(String, Vec<String>)> = Vec::new();
    for service in services {
        if conditions.get(service.as_str()) != Some(&Condition::Waiting) {
            continue;
        }
        let mut seen = vec![service.clone()];
        if let Some(failing) = failing_of(service, &mut seen, &depends_on, &conditions) {
            match waiting.iter_mut().find(|(name, _)| *name == failing) {
                Some((_, others)) => others.push(service.clone()),
                None => waiting.push((failing, vec![service.clone()])),
            }
        }
    }
    waiting
}

/// `withWaitingServices`: each failing service's finding naming the services
/// that wait for it.
pub fn with_waiting_services(
    findings: Vec<Finding>,
    waiting: &[(String, Vec<String>)],
) -> Vec<Finding> {
    let mut named: Vec<&str> = Vec::new();
    findings
        .into_iter()
        .map(|mut entry| {
            let Some((service, others)) = waiting.iter().find(|(name, _)| {
                !named.contains(&name.as_str())
                    && entry.message.starts_with(&format!("The {name} service "))
            }) else {
                return entry;
            };
            named.push(service);
            let note = if others.len() == 1 {
                format!(
                    "The {} service waits for it, so it has not started.",
                    others[0]
                )
            } else {
                format!(
                    "The {} services wait for it, so they have not started.",
                    listed(others)
                )
            };
            const LAST_LINES: &str = " Its last lines:";
            entry.message = match entry.message.strip_suffix(LAST_LINES) {
                Some(said) => format!("{said} {note}{LAST_LINES}"),
                None => format!("{} {note}", entry.message),
            };
            entry
        })
        .collect()
}

/// Snapshot of Compose services, containers, waiting graph, cached logs, and
/// service findings read in a single pass for `doctor::check`.
#[derive(Debug, Default)]
pub struct ServicesSnapshot {
    /// Raw stdout of `docker compose config --services` (empty when it failed).
    pub services_output: String,
    /// Parsed non-empty service names when `docker compose config --services` succeeded.
    pub compose_services: Option<Vec<String>>,
    /// Service names when both `config --services` and `ps` succeeded.
    pub service_names: Vec<String>,
    /// Parsed container JSON objects from `docker compose ps --all --format json`.
    pub containers: Vec<Value>,
    /// Services whose container state is `running`.
    pub running_services: Vec<String>,
    /// Running services whose health is neither `unhealthy` nor `starting`.
    pub healthy_services: Vec<String>,
    /// `(failing_service, waiting_dependents)` pairs.
    pub waiting: Vec<(String, Vec<String>)>,
    /// Cached `log_details_of` per service read during the check.
    pub logs_read: HashMap<String, Vec<String>>,
    /// Service findings produced by [`service_findings`] + [`with_waiting_services`].
    pub findings: Vec<Finding>,
}

/// Runs Compose service & container discovery once and returns both the
/// service findings and the structured state needed by follow-up doctor checks.
pub fn services_snapshot(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
) -> ServicesSnapshot {
    let in_compose =
        |args: &[&str]| -> Command { compose(folder, env, &words(args)).timeout(COMMAND_TIMEOUT) };
    let services = runner.run(&in_compose(&["config", "--services"]));
    let listed_containers = runner.run(&in_compose(&["ps", "--all", "--format", "json"]));
    let mut snapshot = ServicesSnapshot::default();
    if services.succeeded() {
        snapshot.services_output.clone_from(&services.stdout);
        let parsed: Vec<String> = services
            .stdout
            .split('\n')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        if !parsed.is_empty() {
            snapshot.compose_services = Some(parsed);
        }
    }
    if !services.succeeded() || !listed_containers.succeeded() {
        return snapshot;
    }
    let names: Vec<String> = services
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    // A container that stopped or restarts says whether the kernel killed it only when inspected.
    let containers: Vec<Value> = containers_of(&listed_containers.stdout)
        .into_iter()
        .map(|mut entry| {
            let state = field(&entry, "State").to_lowercase();
            let name = field(&entry, "Name").to_string();
            if entry.get("OOMKilled").is_none()
                && !name.is_empty()
                && (state == "exited" || state == "restarting")
            {
                let inspected = runner.run(
                    &Command::new(
                        "docker",
                        ["inspect", "--format", "{{.State.OOMKilled}}", &name],
                    )
                    .envs(&env.exported())
                    .cwd(folder.to_path_buf())
                    .timeout(COMMAND_TIMEOUT),
                );
                if inspected.succeeded() && inspected.stdout.trim().eq_ignore_ascii_case("true") {
                    if let Value::Object(map) = &mut entry {
                        map.insert("OOMKilled".to_string(), Value::Bool(true));
                    }
                }
            }
            entry
        })
        .collect();
    let running_services: Vec<String> = containers
        .iter()
        .filter(|entry| field(entry, "State").eq_ignore_ascii_case("running"))
        .map(|entry| field(entry, "Service").to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let healthy_services: Vec<String> = containers
        .iter()
        .filter(|entry| {
            let service = field(entry, "Service");
            let health = field(entry, "Health").to_lowercase();
            running_services.iter().any(|r| r == service)
                && health != "unhealthy"
                && health != "starting"
        })
        .map(|entry| field(entry, "Service").to_string())
        .collect();
    let waiting = waiting_services_of(&names, &containers, &mut || {
        let rendered = runner.run(&in_compose(&["config", "--format", "json"]));
        if rendered.succeeded() {
            depends_on_of(&rendered.stdout)
        } else {
            HashMap::new()
        }
    });
    let waiting_names: Vec<&String> = waiting.iter().flat_map(|(_, others)| others).collect();
    let checked: Vec<String> = names
        .iter()
        .filter(|name| !waiting_names.contains(name))
        .cloned()
        .collect();
    let tail = ERROR_SEARCH_LINES.to_string();
    let mut logs_read: HashMap<String, Vec<String>> = HashMap::new();
    let findings = {
        let mut logs_of = |service: &str| -> Vec<String> {
            logs_read
                .entry(service.to_string())
                .or_insert_with(|| {
                    let read = runner.run(&in_compose(&[
                        "logs",
                        "--no-color",
                        "--tail",
                        &tail,
                        service,
                    ]));
                    if read.succeeded() {
                        log_details_of(&log_lines_of(&read.stdout, ERROR_SEARCH_LINES))
                    } else {
                        Vec::new()
                    }
                })
                .clone()
        };
        with_waiting_services(
            service_findings(&checked, &containers, &mut logs_of, env.config()),
            &waiting,
        )
    };
    snapshot.service_names = names;
    snapshot.containers = containers;
    snapshot.running_services = running_services;
    snapshot.healthy_services = healthy_services;
    snapshot.waiting = waiting;
    snapshot.logs_read = logs_read;
    snapshot.findings = findings;
    snapshot
}

/// The services check of `npm run doctor`: the install's services and their
/// containers, read with Compose as `npm start` runs it, and the findings of
/// each. Nothing when Compose cannot list them, as Doctor.js says nothing then.
pub fn services_check(runner: &dyn Runner, folder: &Path, env: &Environment) -> Vec<Finding> {
    services_snapshot(runner, folder, env).findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(list: &[&str]) -> Vec<String> {
        list.iter().map(|line| (*line).to_string()).collect()
    }

    /// A wrong Valkey password, as the server says it (`ou_admin::datastore_failure::waiting_line`).
    const WRONG_PASSWORD: &str = "Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.";
    /// ClickHouse still starting after a reboot: refused, with what to check.
    const CLICKHOUSE_REFUSED: &str = "Waiting for ClickHouse at clickhouse:8123: connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port). Trying again in 30 s.";
    /// PostgreSQL starting up: nothing to check, only to wait.
    const POSTGRES_STARTING: &str =
        "Waiting for PostgreSQL at postgres:5432: starting up (57P03). Trying again in 5 s.";
    /// A cause the server could not place keeps its own dots.
    const UNKNOWN_WITH_DOTS: &str = "Waiting for ClickHouse at ch.example.com:8443: unexpected error: getaddrinfo EBUSY ch.example.com. Trying again in 5 s.";
    const STARTED: &str = "Applying schema migration AddFooIndex1809230000000 (3 of 12).";
    const STILL: &str = "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: running, not waiting for a lock.";
    const LOCKED: &str = "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 5m00s so far: waiting for a lock held by pid 4321 (\"psql\", idle in transaction, in a transaction open 12m00s).";
    const DONE: &str = "Applied schema migration AddFooIndex1809230000000 (3 of 12) in 5m12s.";

    fn in_progress(
        kind: &str,
        name: &str,
        place: &str,
        waits_for_lock: bool,
    ) -> MigrationInProgress {
        MigrationInProgress {
            kind: kind.to_string(),
            name: name.to_string(),
            place: place.to_string(),
            waits_for_lock,
        }
    }

    #[test]
    fn the_wait_line_says_which_datastore_where_why_what_to_check_and_when() {
        assert_eq!(
            datastore_wait_of(&lines(&[WRONG_PASSWORD])),
            Some(DatastoreWait {
                datastore: "Valkey".to_string(),
                address: "valkey:6379".to_string(),
                cause: "authentication failed (WRONGPASS)".to_string(),
                check: "Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).".to_string(),
                retry_seconds: 20,
            })
        );
        assert_eq!(
            datastore_wait_of(&lines(&[POSTGRES_STARTING])),
            Some(DatastoreWait {
                datastore: "PostgreSQL".to_string(),
                address: "postgres:5432".to_string(),
                cause: "starting up (57P03)".to_string(),
                check: String::new(),
                retry_seconds: 5,
            })
        );
        assert_eq!(
            datastore_wait_of(&lines(&[UNKNOWN_WITH_DOTS])).map(|wait| wait.cause),
            Some("unexpected error: getaddrinfo EBUSY ch.example.com".to_string())
        );
        // The last such line, wherever the logger put it on the line.
        let read = datastore_wait_of(&[
            format!("2026-12-04T10:00:00Z ERROR {WRONG_PASSWORD}"),
            "some other line".to_string(),
            format!(r#"{{"level":"error","message":"{CLICKHOUSE_REFUSED}"}}"#),
            "and another".to_string(),
        ]);
        assert_eq!(
            read.map(|wait| wait.datastore),
            Some("ClickHouse".to_string())
        );
        assert_eq!(
            datastore_wait_of(&lines(&["nothing about a datastore"])),
            None
        );
        assert_eq!(datastore_wait_of(&[]), None);
        // Not the line: no address, no retry, another datastore.
        for line in [
            "Waiting for PostgreSQL at : refused. Trying again in 5 s.",
            "Waiting for PostgreSQL at postgres:5432: refused. Trying again soon.",
            "Waiting for MySQL at mysql:3306: refused. Trying again in 5 s.",
            "Waiting for PostgreSQL at postgres:5432: . Trying again in 5 s.",
        ] {
            assert_eq!(datastore_wait_of(&lines(&[line])), None, "{line}");
        }
    }

    #[test]
    fn what_a_service_said_since_its_last_wait_is_all_it_said_when_it_never_waited() {
        assert_eq!(
            lines_since_datastore_wait(&lines(&[STARTED, POSTGRES_STARTING, "a"])),
            lines(&["a"]).as_slice()
        );
        assert!(lines_since_datastore_wait(&lines(&[WRONG_PASSWORD])).is_empty());
        assert_eq!(
            lines_since_datastore_wait(&lines(&["a", STARTED])),
            lines(&["a", STARTED]).as_slice()
        );
        assert!(lines_since_datastore_wait(&[]).is_empty());
    }

    #[test]
    fn what_to_check_reads_without_the_helm_chart_s_values() {
        assert_eq!(
            compose_check_of("Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret)."),
            "Check VALKEY_PASSWORD in config.env."
        );
        assert_eq!(
            compose_check_of("Check DATABASE_NAME in config.env (Helm: externalPostgres.database), or create the database."),
            "Check DATABASE_NAME in config.env, or create the database."
        );
        assert_eq!(
            compose_check_of("Check A (Helm: unclosed."),
            "Check A (Helm: unclosed."
        );
        assert_eq!(compose_check_of(""), "");
    }

    #[test]
    fn the_wait_finding_names_the_datastore_the_cause_and_the_setting() {
        let found = datastore_wait_finding_of("app", &lines(&[WRONG_PASSWORD]), Level::Fix);
        let mut expected = Finding::fix(
            "service-waiting-for-datastore",
            "The app service is waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Its last lines:",
            "Check VALKEY_PASSWORD in config.env. Then run npm start. Valkey's own log: npm run logs -- valkey.",
        );
        expected.component = Some("app".to_string());
        expected.details = lines(&[WRONG_PASSWORD]);
        assert_eq!(found, Some(expected));
        assert_eq!(
            datastore_wait_finding_of("app", &lines(&[POSTGRES_STARTING]), Level::Warn)
                .and_then(|found| found.fix),
            Some("Wait a minute, then run npm run doctor again. PostgreSQL's own log: npm run logs -- postgres.".to_string())
        );
        assert_eq!(
            datastore_wait_finding_of("app", &lines(&["fine"]), Level::Warn),
            None
        );
    }

    #[test]
    fn a_migration_started_or_still_running_and_not_done_since_is_in_progress() {
        let foo = in_progress("schema", "AddFooIndex1809230000000", " (3 of 12)", false);
        assert_eq!(
            migration_in_progress_of(&lines(&[STARTED])),
            Some(foo.clone())
        );
        assert_eq!(
            migration_in_progress_of(&lines(&["Postgres pool: 50 connections.", STARTED, STILL])),
            Some(foo)
        );
        assert_eq!(
            migration_in_progress_of(&lines(&[STARTED, LOCKED])).map(|found| found.waits_for_lock),
            Some(true)
        );
        // One done is not, nor any when no migration is said.
        assert_eq!(
            migration_in_progress_of(&lines(&[STARTED, STILL, DONE])),
            None
        );
        assert_eq!(migration_in_progress_of(&[]), None);
        assert_eq!(
            migration_in_progress_of(&lines(&[
                "Applying 12 pending schema migration(s), AddFooIndex1809230000000 first. A statement waits at most 2000 ms for a lock; a migration that runs out is rolled back and retried.",
                "Applied 12 schema migration(s) in 312 s.",
            ])),
            None
        );
        // The latest migration said decides.
        assert_eq!(
            migration_in_progress_of(&lines(&[
                STARTED,
                DONE,
                "Applying data migration AddDefaultThings (1 of 2).",
            ])),
            Some(in_progress("data", "AddDefaultThings", " (1 of 2)", false))
        );
        assert_eq!(
            migration_in_progress_of(&lines(&["Applying startup migration SeedThing."])),
            Some(in_progress("startup", "SeedThing", "", false))
        );
        assert_eq!(
            migration_in_progress_of(&lines(&["Applying schema migration Foo (3)."])),
            Some(in_progress("schema", "Foo", " (3)", false))
        );
        // The names of repairs have a colon.
        assert_eq!(
            migration_in_progress_of(&lines(&[
                "Applying data migration Repair:KubernetesCostsCountedOnce (2 of 5)."
            ])),
            Some(in_progress(
                "data",
                "Repair:KubernetesCostsCountedOnce",
                " (2 of 5)",
                false
            ))
        );
        // A word's end before the verb is needed, as JavaScript's \b needs it.
        assert_eq!(
            migration_in_progress_of(&lines(&["ReApplying schema migration Foo."])),
            None
        );
    }

    #[test]
    fn a_failure_said_after_a_migration_means_it_is_over() {
        for failure in [
            "Database Migration Failed:AddDefaultThings",
            "Startup Migration Failed: SeedThing",
            "Postgres Database Connection Failed",
            r#"Data migration "AddDefaultThings" failed; halting the migration chain (every migration after it is skipped until this one succeeds)."#,
            "Schema migration AddFooIndex1809230000000 could not get its locks: 30 attempt(s) over 600 s",
        ] {
            assert_eq!(
                migration_in_progress_of(&lines(&[STARTED, STILL, failure])),
                None,
                "{failure}"
            );
        }
        // Said before any migration, a failure is not one of its.
        assert!(
            migration_in_progress_of(&lines(&["Database Migration Failed:X", STARTED])).is_some()
        );
    }

    #[test]
    fn a_prefix_or_a_json_line_does_not_hide_a_migration() {
        assert_eq!(
            migration_in_progress_of(&[format!("2026-12-04T10:00:00.000Z INFO {STILL}")])
                .map(|found| found.name),
            Some("AddFooIndex1809230000000".to_string())
        );
        assert_eq!(
            migration_in_progress_of(&[
                serde_json::json!({"level": "INFO", "message": LOCKED}).to_string()
            ]),
            Some(in_progress(
                "schema",
                "AddFooIndex1809230000000",
                " (3 of 12)",
                true
            ))
        );
    }

    #[test]
    fn the_migration_finding_says_which_one_to_let_finish_and_whose_lock() -> Result<(), String> {
        let found =
            migration_in_progress_finding("app", &lines(&[STARTED, LOCKED])).ok_or("no finding")?;
        assert_eq!(found.id.as_deref(), Some("service-migrating"));
        assert_eq!(found.level, Level::Warn);
        assert_eq!(
            found.message,
            "The app service is applying schema migration AddFooIndex1809230000000 (3 of 12), and answers once the migrations are done. Its last lines:"
        );
        assert_eq!(
            found.fix.as_deref(),
            Some("Let it finish: stopping or restarting app now rolls this migration back, and the next start runs it again from the beginning. It is waiting for a lock: its last line names the session that holds it, such as a psql or a backup left open in a transaction. Ending that session lets the migration go on. Run npm run doctor again in a minute.")
        );
        assert_eq!(found.details, lines(&[STARTED, LOCKED]));
        assert_eq!(migration_in_progress_finding("app", &lines(&[DONE])), None);
        Ok(())
    }

    fn running(service: &str, health: &str) -> Value {
        serde_json::json!({"Service": service, "State": "running", "Health": health, "ExitCode": 0})
    }

    fn findings_of(health: &str, log: &[&str]) -> Vec<Finding> {
        let log = lines(log);
        let mut reads = 0;
        let found = service_findings(
            &["app".to_string()],
            &[running("app", health)],
            &mut |_| {
                reads += 1;
                log.clone()
            },
            &Settings::parse(""),
        );
        assert!(reads <= 1, "the log is read once: {reads}");
        found
    }

    #[test]
    fn a_service_waiting_for_a_datastore_or_applying_a_migration_is_said_so() {
        // Failing its health check while it waits for Valkey: to fix, with the setting.
        let found = findings_of("unhealthy", &["Starting OneUptime", WRONG_PASSWORD]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].level, Level::Fix);
        assert_eq!(found[0].message, "The app service is waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Its last lines:");
        // Still starting while ClickHouse starts: worth a look.
        let found = findings_of("starting", &[CLICKHOUSE_REFUSED]);
        assert_eq!(found[0].level, Level::Warn);
        assert_eq!(found[0].message, "The app service is waiting for ClickHouse at clickhouse:8123: connection refused (ECONNREFUSED). Its last lines:");
        // Waited, connected, and now applies a migration: the migration.
        let found = findings_of("starting", &[POSTGRES_STARTING, STARTED]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].message, "The app service is applying schema migration AddFooIndex1809230000000 (3 of 12), and answers once the migrations are done. Its last lines:");
        // A migration cut short by a lost PostgreSQL, then a wait for it: the wait.
        let found = findings_of("unhealthy", &[STARTED, POSTGRES_STARTING]);
        assert_eq!(found[0].message, "The app service is waiting for PostgreSQL at postgres:5432: starting up (57P03). Its last lines:");
        assert_eq!(found[0].level, Level::Fix);
        // A log that says no such thing is told as before.
        assert_eq!(
            findings_of("unhealthy", &["something else"])[0].message,
            "The app service runs, but fails its health check. Its last lines:"
        );
        assert_eq!(
            findings_of("starting", &[])[0].message,
            "The app service is still starting."
        );
        // A service that keeps restarting is said as before, whatever its last lines.
        let restarting = service_findings(
            &["app".to_string()],
            &[serde_json::json!({"Service": "app", "State": "restarting"})],
            &mut |_| lines(&[STARTED]),
            &Settings::parse(""),
        );
        assert_eq!(restarting[0].id.as_deref(), Some("service-restarting"));
    }

    #[test]
    fn a_json_log_line_reads_as_the_text_format_prints_it() {
        assert_eq!(
            readable_log_line(
                r#"{"time":"2026-12-16T10:00:00Z","level":"error","reference":"r1","message":"db failed","error.class":"x"}"#
            ),
            "2026-12-16T10:00:00Z error [ref r1] db failed"
        );
        assert_eq!(readable_log_line("{not json"), "{not json");
        assert_eq!(readable_log_line(r#"{"msg":"x"}"#), r#"{"msg":"x"}"#);
        assert_eq!(readable_log_line("plain line"), "plain line");
    }

    #[test]
    fn compose_prefixes_and_blank_lines_are_left_out() {
        assert_eq!(
            log_lines_of("app-1  | first\n\napp-1  |   \nno prefix | here\n", 10),
            lines(&["first", "here"])
        );
        let long = format!("{} | kept whole", "x".repeat(70));
        assert_eq!(log_lines_of(&long, 10), vec![long.clone()]);
        assert_eq!(log_lines_of("a\nb\nc\n", 2), lines(&["b", "c"]));
    }

    #[test]
    fn the_line_that_says_what_failed_is_shown_before_the_last_lines() {
        let mut log = lines(&["Error: connect ECONNREFUSED", "    at a", "    at b"]);
        for index in 0..20 {
            log.push(format!("line {index}"));
        }
        let shown = log_details_of(&log);
        assert_eq!(
            &shown[..4],
            &lines(&["Error: connect ECONNREFUSED", "    at a", "    at b", "..."])
        );
        assert_eq!(shown.len(), 4 + 12);
        assert_eq!(shown.last().map(String::as_str), Some("line 19"));
        let frames = lines(&[
            "boom failed",
            "  at 1",
            "  at 2",
            "  at 3",
            "  at 4",
            "  at 5",
            "done",
        ]);
        assert_eq!(
            with_fewer_frames_of(&frames),
            lines(&[
                "boom failed",
                "  at 1",
                "  at 2",
                "  at 3",
                "    ... 2 more frames",
                "done"
            ])
        );
        assert!(!is_error_line("errors_total=0"));
        assert!(is_error_line("PANIC: x"));
    }

    #[test]
    fn a_receiver_port_another_program_holds_is_named_with_its_settings() {
        let settings = Settings::parse("GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT=2055\n");
        let rust = lines(&[
            "WARN ou_probe: NetFlow collector could not bind UDP port bind_addr=0.0.0.0:2055 error=Address already in use (os error 98)",
        ]);
        assert_eq!(
            probe_receiver_port_hint("probe-1", &rust, &settings),
            " Another program on this server holds port 2055, where probe-1's flow collector listens: set GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT or GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT in config.env to a free port above 1024, or to 0 to close it, or GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED=false to turn the flow collector off, then run npm start."
        );
        let node = lines(&["Syslog receiver could not bind UDP port 5140 (EADDRINUSE)"]);
        assert!(
            probe_receiver_port_hint("probe-2", &node, &Settings::parse(""))
                .contains("set GLOBAL_PROBE_2_SYSLOG_RECEIVER_PORT in config.env")
        );
        let older = lines(&["listen EADDRINUSE: address already in use 0.0.0.0:162"]);
        assert!(
            probe_receiver_port_hint("probe-1", &older, &Settings::parse(""))
                .contains("holds port 162, where probe-1's SNMP trap receiver listens")
        );
        assert_eq!(
            probe_receiver_port_hint("app", &older, &Settings::parse("")),
            ""
        );
        let refused = lines(&["Syslog receiver could not bind UDP port 5140 (EACCES)"]);
        assert_eq!(
            probe_receiver_port_hint("probe-1", &refused, &Settings::parse("")),
            ""
        );
    }

    #[test]
    fn memory_advice_follows_the_low_ram_profile() {
        assert!(out_of_memory_advice(&Settings::parse(""))
            .starts_with("Give Docker more RAM, or turn on the low-RAM profile"));
        assert!(
            out_of_memory_advice(&Settings::parse("ONEUPTIME_COMPOSE_OVERLAY=low-ram\n"))
                .starts_with("Give Docker more RAM. The low-RAM profile is on")
        );
        assert!(out_of_memory_advice(&Settings::parse(
            "COMPOSE_FILE=docker-compose.yml;x/docker-compose.low-ram.yml\nCOMPOSE_PATH_SEPARATOR=;\n"
        ))
        .starts_with("Give Docker more RAM. The low-RAM profile is on"));
    }

    #[test]
    fn containers_are_read_as_one_array_or_one_object_a_line() {
        assert_eq!(
            containers_of(r#"[{"Service":"app"},{"Service":"worker"}]"#).len(),
            2
        );
        assert_eq!(
            containers_of("{\"Service\":\"app\"}\n{\"Service\":\"worker\"}\nnot json\n").len(),
            2
        );
        assert!(containers_of("  ").is_empty());
    }

    #[test]
    fn who_waits_for_a_failing_service_is_found_through_others_that_wait() {
        let names = lines(&["app", "ingress", "probe-1", "worker"]);
        let containers = vec![
            serde_json::json!({"Service": "app", "State": "restarting"}),
            serde_json::json!({"Service": "ingress", "State": "created"}),
            serde_json::json!({"Service": "worker", "State": "running"}),
        ];
        let mut asked = 0;
        let waiting = waiting_services_of(&names, &containers, &mut || {
            asked += 1;
            HashMap::from([
                ("ingress".to_string(), vec!["app".to_string()]),
                ("probe-1".to_string(), vec!["ingress".to_string()]),
            ])
        });
        assert_eq!(asked, 1);
        assert_eq!(
            waiting,
            vec![("app".to_string(), lines(&["ingress", "probe-1"]))]
        );
        let named = with_waiting_services(
            vec![Finding::fix(
                "service-restarting",
                "The app service keeps restarting, so it never stays up. Its last lines:",
                "x",
            )],
            &waiting,
        );
        assert_eq!(
            named[0].message,
            "The app service keeps restarting, so it never stays up. The ingress and probe-1 services wait for it, so they have not started. Its last lines:"
        );
        let mut never = || -> HashMap<String, Vec<String>> { HashMap::new() };
        assert!(waiting_services_of(&names[..1], &containers, &mut never).is_empty());
        assert_eq!(
            depends_on_of(r#"{"services":{"a":{"depends_on":{"b":{"condition":"service_healthy"}}},"c":{"depends_on":["a"]},"d":{}}}"#)
                .get("a"),
            Some(&lines(&["b"]))
        );
        assert!(depends_on_of("nonsense").is_empty());
    }
}
