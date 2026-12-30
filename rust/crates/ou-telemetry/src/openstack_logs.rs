//! A record an OpenStack service wrote, read as Node's `OpenStackLogs.stampOpenStackLogRecord`
//! read it (#15393): its line in oslo.log's text or JSON format, the journal's own fields beside
//! it, the service, component and host it is from, its request and who made it, the instance it
//! is about, the failure it says happened, a load balancer's health check, the severity and the
//! time it says, and the notification it holds. Its secrets are gone from its body before
//! anything else reads it.

use crate::inventory::openstack::notifications::{
    attribute as event_attribute, read_notification, LineContext, OpenStackEvent,
    NOTIFICATION_LOGGER_PREFIX,
};
use crate::inventory::openstack::short_host_name;
use crate::openstack_scrub::{
    remove_openstack_secret_fields, scrub_openstack_secrets, scrub_openstack_secrets_cut,
};
use crate::special_logs::{
    read_notification_message, strip_ansi_codes, MAX_OPENSTACK_LOG_BODY_LENGTH,
};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A load balancer's check of a service (`OPENSTACK_LOG_NOISE_HEALTH_CHECK`).
pub const OPENSTACK_LOG_NOISE_HEALTH_CHECK: &str = "health-check";

/// What a cut body ends with (`TRUNCATED_NOTE`).
const TRUNCATED_NOTE: &str = "… (truncated by OneUptime)";
/// Where oslo.log's traceback starts (`TRACEBACK_START`).
const TRACEBACK_START: &str = "Traceback (most recent call last)";
const MAX_HEADER_LENGTH: usize = 16 * 1024;
const MAX_LOGGER_LENGTH: usize = 200;
const MAX_CONTEXT_LENGTH: usize = 1024;
const MAX_ATTRIBUTE_LENGTH: usize = 255;
const MAX_SIGNAL_SCAN_LENGTH: usize = 64 * 1024;
const MAX_INSTANCE_MENTION_SCAN_LENGTH: usize = 4 * 1024;
const UUID_LENGTH: usize = 36;

/// The attributes a record's stamp writes (`OpenStackLogAttribute`).
pub mod attribute {
    /// The service the record is from.
    pub const SERVICE: &str = "openstack.service";
    /// The project the service belongs to: nova for nova-compute.
    pub const COMPONENT: &str = "openstack.component";
    /// The host, by its short name.
    pub const HOST: &str = "openstack.host";
    /// The logger.
    pub const LOGGER: &str = "openstack.logger";
    /// The request.
    pub const REQUEST_ID: &str = "openstack.request_id";
    /// The request it started from.
    pub const GLOBAL_REQUEST_ID: &str = "openstack.global_request_id";
    /// The first request of its chain.
    pub const REQUEST_ROOT_ID: &str = "openstack.request_root_id";
    /// Who made it.
    pub const USER_ID: &str = "openstack.user_id";
    /// Who made it, by name.
    pub const USER_NAME: &str = "openstack.user_name";
    /// For which project.
    pub const PROJECT_ID: &str = "openstack.project_id";
    /// For which project, by name.
    pub const PROJECT_NAME: &str = "openstack.project_name";
    /// The instance it is about.
    pub const INSTANCE_ID: &str = "openstack.instance_id";
    /// oslo.log's own word: DEBUG, INFO, WARNING, ERROR, CRITICAL.
    pub const LEVEL: &str = "openstack.log.level";
    /// How it was written.
    pub const FORMAT: &str = "openstack.log.format";
    /// A failure every operator knows by its words.
    pub const SIGNAL: &str = "openstack.log.signal";
    /// A load balancer's check of a service.
    pub const NOISE: &str = "openstack.log.noise";
}

/// How a record was written (`OpenStackLogFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenStackLogFormat {
    /// oslo.log's text format.
    #[default]
    Oslo,
    /// oslo.log's JSON formatter.
    OsloJson,
    /// A notification or an instance action sent as JSON on its own.
    Notification,
    /// Anything else a service's unit wrote: uWSGI's own lines, say.
    Other,
}

impl OpenStackLogFormat {
    /// The format as the record keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Oslo => "oslo",
            Self::OsloJson => "oslo-json",
            Self::Notification => "notification",
            Self::Other => "other",
        }
    }
}

/// The fields of a line (`OpenStackLogLine`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenStackLogLine {
    /// How it was written.
    pub format: OpenStackLogFormat,
    /// When it says it happened.
    pub time: Option<DateTime<Utc>>,
    /// The process that wrote it.
    pub process_id: String,
    /// Its level.
    pub level: String,
    /// Its logger.
    pub logger: String,
    /// Its request.
    pub request_id: String,
    /// The request it started from.
    pub global_request_id: String,
    /// Who made it.
    pub user_id: String,
    /// Who made it, by name.
    pub user_name: String,
    /// For which project.
    pub project_id: String,
    /// For which project, by name.
    pub project_name: String,
    /// The instance it is about.
    pub instance_id: String,
    /// The host it names.
    pub hostname: String,
    /// What it says.
    pub message: String,
}

impl OpenStackLogLine {
    fn empty(format: OpenStackLogFormat) -> Self {
        Self {
            format,
            ..Self::default()
        }
    }
}

/// What reading a record says of it (`OpenStackLogStamp`).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenStackLogStamp {
    /// Written over whatever the record carried under the same keys.
    pub attributes: BTreeMap<String, String>,
    /// What comes out of the record for good: a traceback the agent handed over beside it.
    pub removed_attributes: Vec<String>,
    /// `None` keeps the severity the record came with.
    pub severity_number: Option<i32>,
    /// When the line says it happened: for a record that came without a time.
    pub time: Option<DateTime<Utc>>,
    /// Its body, its secrets gone.
    pub body: String,
    /// The event it holds, when it is a notification.
    pub event: Option<OpenStackEvent>,
}

/// `cut`: the first `limit` characters.
fn cut(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// `cutWhole`: at most `limit` bytes, never half of a character.
fn cut_whole(value: &str, limit: usize) -> &str {
    let mut end = limit.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value.get(..end).unwrap_or_default()
}

/// The first `limit` bytes of `text`, never half of a character.
fn prefix(text: &str, limit: usize) -> &str {
    cut_whole(text, limit)
}

fn read_digits(bytes: &[u8], from: usize, count: usize) -> Option<i64> {
    let digits = bytes.get(from..from + count)?;
    digits.iter().try_fold(0_i64, |value, byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + i64::from(byte - b'0'))
    })
}

/// A date as JavaScript's `Date.UTC` makes it: a month, a day or a time past its end carries
/// into the next.
fn utc_date(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    millisecond: i64,
) -> Option<DateTime<Utc>> {
    let months = year * 12 + (month - 1);
    let first = NaiveDate::from_ymd_opt(
        i32::try_from(months.div_euclid(12)).ok()?,
        u32::try_from(months.rem_euclid(12) + 1).ok()?,
        1,
    )?;
    let start = first.and_hms_opt(0, 0, 0)?.and_utc();
    start.checked_add_signed(
        Duration::days(day - 1)
            + Duration::hours(hour)
            + Duration::minutes(minute)
            + Duration::seconds(second)
            + Duration::milliseconds(millisecond),
    )
}

/// oslo.log's asctime and msecs at the start of a line (`readLineTime`): `2026-10-30
/// 10:00:00.123`, in the machine's zone with none written, read as UTC. Its length too.
fn read_line_time(text: &str, from: usize) -> Option<(DateTime<Utc>, usize)> {
    let bytes = text.as_bytes();
    let year = read_digits(bytes, from, 4)?;
    let month = read_digits(bytes, from + 5, 2)?;
    let day = read_digits(bytes, from + 8, 2)?;
    let hour = read_digits(bytes, from + 11, 2)?;
    let minute = read_digits(bytes, from + 14, 2)?;
    let second = read_digits(bytes, from + 17, 2)?;
    let millisecond = read_digits(bytes, from + 20, 3)?;
    let at = |offset: usize| bytes.get(from + offset).copied();
    if at(4) != Some(b'-')
        || at(7) != Some(b'-')
        || !matches!(at(10), Some(b' ' | b'T'))
        || at(13) != Some(b':')
        || at(16) != Some(b':')
        || !matches!(at(19), Some(b'.' | b','))
    {
        return None;
    }
    let time = utc_date(year, month, day, hour, minute, second, millisecond)?;
    Some((time, 23))
}

const LEVELS: [&str; 9] = [
    "TRACE", "DEBUG", "INFO", "AUDIT", "WARNING", "WARN", "ERROR", "CRITICAL", "FATAL",
];

/// A logger's name holds a colon as well: oslo.messaging names a logger after what it notifies
/// of, and Keystone's extensions name their records `OS-TRUST:trust`.
fn is_logger_character(byte: Option<u8>) -> bool {
    byte.is_some_and(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b':')
    })
}

/// `isOpenStackUuid`.
pub fn is_openstack_uuid(value: &str) -> bool {
    value.len() == UUID_LENGTH
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// `isOpenStackKeystoneId`: 32 hex digits, with or without a UUID's dashes.
pub fn is_openstack_keystone_id(value: &str) -> bool {
    is_openstack_uuid(value) || (value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_absent(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.is_empty() || matches!(value, "-" | "None" | "none"))
}

/// What is inside the `[brackets]` after the logger (`readContext`):
///
/// ```text
/// -                                              no request: a periodic task, a thread
/// req-g req-r user project - - default default   oslo.log's, with a global ID
/// None req-r user project - - default default    the same, with none
/// req-r user project - - -                       before global IDs, and OpenStack-Helm's
/// None req-r project-name user-name              DevStack's own identity format
/// ```
fn read_context(context: &str, line: &mut OpenStackLogLine) {
    let words: Vec<&str> = context.trim().split(' ').collect();
    let first = words.first().copied();
    let second = words.get(1).copied();
    let Some(first) = first.filter(|first| !first.is_empty() && *first != "-") else {
        return;
    };
    let identity: &[&str] = if second.is_some_and(|second| second.starts_with("req-")) {
        if !is_absent(Some(first)) && first.starts_with("req-") {
            line.global_request_id = first.to_string();
        }
        line.request_id = second.unwrap_or_default().to_string();
        words.get(2..).unwrap_or_default()
    } else if first.starts_with("req-") {
        line.request_id = first.to_string();
        words.get(1..).unwrap_or_default()
    } else {
        return;
    };
    // Two words is DevStack's "%(project_name)s %(user_name)s". Any other number is
    // oslo.log's default, which starts with the user and then the project.
    let is_project_first = identity.len() == 2;
    let (user, project) = if is_project_first {
        (identity.get(1).copied(), identity.first().copied())
    } else {
        (identity.first().copied(), identity.get(1).copied())
    };
    if let Some(user) = user.filter(|user| !is_absent(Some(user))) {
        if is_openstack_keystone_id(user) {
            line.user_id = cut(user, MAX_ATTRIBUTE_LENGTH);
        } else {
            line.user_name = cut(user, MAX_ATTRIBUTE_LENGTH);
        }
    }
    if let Some(project) = project.filter(|project| !is_absent(Some(project))) {
        if is_openstack_keystone_id(project) {
            line.project_id = cut(project, MAX_ATTRIBUTE_LENGTH);
        } else {
            line.project_name = cut(project, MAX_ATTRIBUTE_LENGTH);
        }
    }
}

/// The fields of a line of text, from its first line (`readOpenStackLogLine`). `None` when it is
/// not oslo.log's, which every other line a unit writes is not, uWSGI's own for one.
pub fn read_openstack_log_line(text: &str) -> Option<OpenStackLogLine> {
    let first_line = text.find('\n').map_or(text, |end| &text[..end]);
    let header = prefix(first_line, MAX_HEADER_LENGTH);
    let bytes = header.as_bytes();
    let at = |position: usize| bytes.get(position).copied();
    let mut line = OpenStackLogLine::empty(OpenStackLogFormat::Oslo);
    let mut position = 0usize;

    if let Some((time, length)) = read_line_time(header, 0) {
        line.time = Some(time);
        position = length;
        if at(position) != Some(b' ') {
            return None;
        }
        position += 1;
        let process_start = position;
        while at(position).is_some_and(|byte| byte.is_ascii_digit()) {
            position += 1;
        }
        if position > process_start && at(position) == Some(b' ') {
            line.process_id = header[process_start..position].to_string();
            position += 1;
        } else {
            return None;
        }
    }

    let level_start = position;
    while position - level_start <= 8 && at(position).is_some_and(|byte| byte.is_ascii_uppercase())
    {
        position += 1;
    }
    let level = &header[level_start..position];
    if !LEVELS.contains(&level) || at(position) != Some(b' ') {
        return None;
    }
    line.level = if level == "WARN" { "WARNING" } else { level }.to_string();
    position += 1;

    let logger_start = position;
    // A colon only inside a name: "ERROR something: went wrong" has no logger at all.
    while position - logger_start <= MAX_LOGGER_LENGTH
        && (is_logger_character(at(position))
            || (at(position) == Some(b':') && is_logger_character(at(position + 1))))
    {
        position += 1;
    }
    if position == logger_start
        || position - logger_start > MAX_LOGGER_LENGTH
        || at(position - 1) == Some(b':')
    {
        return None;
    }
    line.logger = header[logger_start..position].to_string();

    // A level and a logger alone say little: the rest of the line says it is really oslo.log's.
    let at_context = at(position + 1) == Some(b'[');
    if at(position) == Some(b' ') {
        position += 1;
    } else if position < bytes.len() {
        return None;
    }

    if at_context {
        let close = header[position..].find(']').map(|found| position + found);
        let content = match close {
            Some(close) if close - position <= MAX_CONTEXT_LENGTH => &header[position + 1..close],
            _ => "",
        };
        if let Some(close) =
            close.filter(|_| !content.is_empty() && !content.starts_with("instance:"))
        {
            read_context(content, &mut line);
            position = close + 1;
            if at(position) == Some(b' ') {
                position += 1;
            }
        }
    }

    const INSTANCE_PREFIX: &str = "[instance: ";
    if header[position..].starts_with(INSTANCE_PREFIX) {
        if let Some(close) = header[position..].find(']').map(|found| position + found) {
            let id = &header[position + INSTANCE_PREFIX.len()..close];
            if is_openstack_uuid(id) {
                line.instance_id = id.to_string();
                position = close + 1;
                if at(position) == Some(b' ') {
                    position += 1;
                }
            }
        }
    }

    line.message = text[position..].to_string();
    Some(line)
}

/// `readString`: the first of `keys` that holds text, or a finite number, as text.
fn read_string(source: Option<&Map<String, Value>>, keys: &[&str]) -> String {
    let Some(source) = source else {
        return String::new();
    };
    for key in keys {
        match source.get(*key) {
            Some(Value::String(text)) if !text.trim().is_empty() => {
                return text.trim().to_string();
            }
            Some(Value::Number(number)) => return number.to_string(),
            _ => {}
        }
    }
    String::new()
}

/// oslo.log's JSON formatter (`readOsloJson`): `message` is the line, `levelname` and `name`
/// its level and logger, `context` the request, `error_summary` the exception a line in text
/// ends with, and `traceback` a list of lines. `msg` and `args` are not read and do not stay:
/// `args` is the values a service was logging, secrets included. The line, the body with its
/// secrets gone, and the message as it was written, for a notification to be read from.
fn read_oslo_json(parsed: &Map<String, Value>) -> Option<(OpenStackLogLine, String, String)> {
    let (Some(Value::String(level)), Some(Value::String(logger)), Some(Value::String(raw))) = (
        parsed.get("levelname"),
        parsed.get("name"),
        parsed.get("message"),
    ) else {
        return None;
    };
    let mut line = OpenStackLogLine::empty(OpenStackLogFormat::OsloJson);
    let context = parsed.get("context").and_then(Value::as_object);
    let extra = parsed.get("extra").and_then(Value::as_object);
    let instance = extra
        .and_then(|extra| extra.get("instance"))
        .and_then(Value::as_object);
    let summary = read_string(Some(parsed), &["error_summary"]);
    line.level = cut(level, 16);
    line.logger = cut(logger, MAX_LOGGER_LENGTH);
    line.message = scrub_openstack_secrets(&if summary.is_empty() {
        raw.clone()
    } else {
        format!("{raw}: {summary}")
    });
    line.process_id = read_string(Some(parsed), &["process"]);
    line.hostname = cut(
        &read_string(Some(parsed), &["hostname"]),
        MAX_ATTRIBUTE_LENGTH,
    );
    let from_context = |keys: &[&str]| cut(&read_string(context, keys), MAX_ATTRIBUTE_LENGTH);
    line.request_id = from_context(&["request_id"]);
    line.global_request_id = from_context(&["global_request_id"]);
    line.user_id = from_context(&["user", "user_id"]);
    line.user_name = from_context(&["user_name"]);
    line.project_id = from_context(&["project", "project_id", "tenant"]);
    line.project_name = from_context(&["project_name"]);
    let instance_id = [
        read_string(instance, &["uuid"]),
        read_string(extra, &["instance_uuid"]),
        read_string(context, &["instance_uuid", "resource_uuid"]),
    ]
    .into_iter()
    .find(|id| !id.is_empty())
    .unwrap_or_default();
    if is_openstack_uuid(&instance_id) {
        line.instance_id = instance_id;
    }
    if let Some(created) = parsed.get("created").and_then(Value::as_f64) {
        // A Date keeps whole milliseconds, cut toward zero.
        let millis = (created * 1000.0).trunc();
        if millis.is_finite() {
            #[allow(clippy::cast_possible_truncation)]
            let millis = millis as i64;
            line.time = DateTime::<Utc>::from_timestamp_millis(millis);
        }
    }
    let body = match parsed.get("traceback") {
        Some(Value::Array(traceback)) => {
            let mut lines = vec![line.message.clone()];
            lines.extend(
                traceback
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string),
            );
            scrub_openstack_secrets(&lines.join("\n"))
        }
        _ => line.message.clone(),
    };
    Some((line, body, raw.clone()))
}

/// `readRecordString`: the first of the record's `keys` that holds text.
fn read_record_string(attributes: &BTreeMap<String, String>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| {
            attributes
                .get(*key)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_default()
        .to_string()
}

/// DevStack's units, by the short name it gives each service, as the binary every other
/// deployment names it by (`DEVSTACK_UNIT_SERVICES`).
const DEVSTACK_UNIT_SERVICES: [(&str, &str); 25] = [
    ("n-api", "nova-api"),
    ("n-api-meta", "nova-api-metadata"),
    ("n-cond-cell1", "nova-conductor"),
    ("n-super-cond", "nova-conductor"),
    ("n-sch", "nova-scheduler"),
    ("n-cpu", "nova-compute"),
    ("n-novnc-cell1", "nova-novncproxy"),
    ("n-spice-cell1", "nova-spicehtml5proxy"),
    ("n-sproxy-cell1", "nova-serialproxy"),
    ("c-api", "cinder-api"),
    ("c-sch", "cinder-scheduler"),
    ("c-vol", "cinder-volume"),
    ("c-bak", "cinder-backup"),
    ("g-api", "glance-api"),
    ("q-svc", "neutron-server"),
    ("neutron-api", "neutron-server"),
    ("q-agt", "neutron-openvswitch-agent"),
    ("q-dhcp", "neutron-dhcp-agent"),
    ("q-l3", "neutron-l3-agent"),
    ("q-meta", "neutron-metadata-agent"),
    ("q-ovn-metadata-agent", "neutron-ovn-metadata-agent"),
    ("q-ovn-agent", "neutron-ovn-agent"),
    ("ceilometer-acompute", "ceilometer-polling"),
    ("keystone", "keystone"),
    ("placement-api", "placement-api"),
];

/// The words a unit, file or container is named with beside the service's own, which only say
/// how it runs (`SERVICE_NAME_ENDINGS`).
const SERVICE_NAME_ENDINGS: [&str; 4] = ["-os-compute", "-wsgi-public", "-wsgi-admin", "-wsgi"];

fn without_ending(name: &str) -> &str {
    SERVICE_NAME_ENDINGS
        .iter()
        .find_map(|ending| name.strip_suffix(ending))
        .unwrap_or(name)
}

/// A systemd unit as a service (`getOpenStackServiceOfUnit`): `devstack@n-cpu.service` is
/// nova-compute.
pub fn get_openstack_service_of_unit(unit: &str) -> String {
    let mut name = unit.trim();
    name = name.strip_suffix(".service").unwrap_or(name);
    if let Some(at) = name.find('@') {
        name = &name[at + 1..];
    }
    DEVSTACK_UNIT_SERVICES
        .iter()
        .find(|(short, _)| *short == name)
        .map_or_else(
            || without_ending(name).to_string(),
            |(_, service)| (*service).to_string(),
        )
}

/// A log file as a service (`getOpenStackServiceOfFile`): `/var/log/kolla/nova/nova-compute.log`
/// is nova-compute. With `log_dir` and no `log_file`, a service under uWSGI has no program of its
/// own, `<frozen importlib._bootstrap>.log`: its folder says whose it is.
pub fn get_openstack_service_of_file(path: &str) -> String {
    let slash = path.rfind('/');
    let mut name = slash.map_or(path, |slash| &path[slash + 1..]);
    name = name.strip_suffix(".log").unwrap_or(name);
    if name.contains(' ') || name.starts_with('<') {
        return match slash.filter(|slash| *slash > 0) {
            Some(slash) => {
                let folder_start = path[..slash].rfind('/').map_or(0, |found| found + 1);
                path[folder_start..slash].to_string()
            }
            None => String::new(),
        };
    }
    without_ending(name).to_string()
}

/// The project a service belongs to (`getComponent`): nova for nova-compute, and for
/// nova.compute.manager.
fn get_component(service_or_logger: &str) -> &str {
    let end = service_or_logger
        .find(['-', '.', '_'])
        .unwrap_or(service_or_logger.len());
    &service_or_logger[..end]
}

/// The words of each failure, in the spellings the services use for it (`SIGNAL_PHRASES`).
const SIGNAL_PHRASES: [(&str, &[&str]); 4] = [
    ("no-valid-host", &["No valid host was found", "NoValidHost"]),
    (
        "rabbitmq-connection-lost",
        &[
            "MessagingTimeout",
            "Timed out waiting for a reply to message ID",
            "Unable to connect to AMQP server",
        ],
    ),
    (
        "database-connection-lost",
        &[
            "DBConnectionError",
            "Lost connection to MySQL server",
            "Can't connect to MySQL server",
            "MySQL server has gone away",
            "Lost connection to server during query",
            "could not connect to server",
            "SQL connection failed",
        ],
    ),
    (
        "token-validation-failing",
        &[
            "not a recognized Fernet token",
            "Authorization failed for token",
            "Failed to validate token",
            "Token validation failure",
            "Unable to validate token",
            "Could not validate the token",
        ],
    ),
];

/// Which failure a record says happened, if any (`readOpenStackLogSignal`): only at WARNING or
/// worse, as a DEBUG line mentioning one is not one, read within its first 64 KiB.
pub fn read_openstack_log_signal(level: &str, text: &str) -> Option<&'static str> {
    if !matches!(level, "WARNING" | "ERROR" | "CRITICAL" | "FATAL") {
        return None;
    }
    let text = prefix(text, MAX_SIGNAL_SCAN_LENGTH);
    for (signal, phrases) in SIGNAL_PHRASES {
        if phrases.iter().any(|phrase| text.contains(phrase)) {
            return Some(signal);
        }
    }
    // "AMQP server on <host> is unreachable" has the address in the middle.
    if let Some(amqp) = text.find("AMQP server on ") {
        if text[amqp..].contains("is unreachable") {
            return Some("rabbitmq-connection-lost");
        }
    }
    // oslo.messaging's own words for losing it, which name no bus.
    if text.contains("impl_rabbit") && text.contains("Connection failed: ") {
        return Some("rabbitmq-connection-lost");
    }
    None
}

const HEALTH_CHECK_PATHS: [&str; 4] = ["/", "/healthcheck", "/healthcheck/", "/healthz"];
/// What an API's path starts with where one server holds them all, as DevStack's Apache does.
const API_PATH_PREFIXES: [&str; 6] = [
    "/identity",
    "/compute",
    "/volume",
    "/image",
    "/placement",
    "/networking",
];

fn is_health_check_path(path: &str) -> bool {
    HEALTH_CHECK_PATHS.contains(&path)
        || API_PATH_PREFIXES.iter().any(|api| {
            path.strip_prefix(api)
                .is_some_and(|rest| HEALTH_CHECK_PATHS.contains(&rest))
        })
}

/// How an API's own log writes a request (`HEALTH_CHECK_METHODS`): oslo.log's request line has
/// `"GET /path"` in quotes, and uWSGI's own says `] GET /path => generated`.
const HEALTH_CHECK_METHODS: [&str; 6] = [
    "\"GET ",
    "\"HEAD ",
    "\"OPTIONS ",
    "] GET ",
    "] HEAD ",
    "] OPTIONS ",
];

/// A request line for a load balancer's check (`isHealthCheckMessage`). Only the API's own
/// access lines count: a person's "GET /" reads the same, and costs nothing.
fn is_health_check_message(text: &str) -> bool {
    let message = prefix(text, 1024);
    HEALTH_CHECK_METHODS.iter().any(|method| {
        message.find(method).is_some_and(|at| {
            let rest = &message[at + method.len()..];
            let path_end = rest.find([' ', '"']).unwrap_or(rest.len());
            is_health_check_path(&rest[..path_end])
        })
    })
}

fn is_health_check_line(line: &OpenStackLogLine) -> bool {
    matches!(line.level.as_str(), "INFO" | "DEBUG") && is_health_check_message(&line.message)
}

/// uWSGI's own line for a request, which its service's unit holds beside oslo.log's.
fn is_uwsgi_request_line(body: &str) -> bool {
    body.starts_with("[pid: ")
}

/// What a line calls an instance when it was not written with its prefix (`INSTANCE_MENTIONS`).
const INSTANCE_MENTIONS: [&str; 4] = ["instance", "server_uuid", "device_id", "consumer"];

/// An instance named in a line that was not written with its prefix (`findInstanceMention`).
fn find_instance_mention(message: &str) -> String {
    let text = prefix(message, MAX_INSTANCE_MENTION_SCAN_LENGTH);
    let lower = text.to_ascii_lowercase();
    for mention in INSTANCE_MENTIONS {
        let mut from = 0usize;
        while let Some(found) = lower[from..].find(mention) {
            let at = from + found;
            let mut position = at + mention.len();
            let limit = text.len().min(position + 16);
            while position < limit {
                if text.as_bytes()[position].is_ascii_hexdigit() {
                    if let Some(candidate) = text.get(position..position + UUID_LENGTH) {
                        if is_openstack_uuid(candidate) {
                            return candidate.to_string();
                        }
                    }
                }
                position += 1;
            }
            from = at + mention.len();
        }
    }
    String::new()
}

/// `SEVERITY_BY_LEVEL`.
fn severity_of_level(level: &str) -> Option<i32> {
    match level {
        "TRACE" => Some(1),
        "DEBUG" => Some(5),
        "INFO" | "AUDIT" => Some(9),
        "WARNING" => Some(13),
        "ERROR" => Some(17),
        "CRITICAL" | "FATAL" => Some(21),
        _ => None,
    }
}

/// journald's PRIORITY, for a line that does not say its own level (`severityOfPriority`).
fn severity_of_priority(priority: &str) -> Option<i32> {
    match priority {
        "0" | "1" | "2" => Some(21),
        "3" => Some(17),
        "4" => Some(13),
        "5" | "6" => Some(9),
        "7" => Some(5),
        _ => None,
    }
}

/// The record's service, from what said which unit, file or container wrote it
/// (`readRecordService`).
fn read_record_service(attributes: &BTreeMap<String, String>) -> String {
    let unit = read_record_string(attributes, &["journald.unit"]);
    if !unit.is_empty() {
        return get_openstack_service_of_unit(&unit);
    }
    let file = read_record_string(attributes, &["log.file.path", "log.file.name"]);
    if !file.is_empty() {
        return get_openstack_service_of_file(&file);
    }
    let container = read_record_string(
        attributes,
        &["resource.k8s.container.name", "k8s.container.name"],
    );
    if !container.is_empty() {
        return without_ending(&container).to_string();
    }
    let identifier = read_record_string(attributes, &["journald.identifier"]);
    without_ending(&identifier).to_string()
}

fn read_record_host(
    attributes: &BTreeMap<String, String>,
    line: Option<&OpenStackLogLine>,
) -> String {
    let host = read_record_string(
        attributes,
        &[
            "journald.hostname",
            "resource.openstack.node.name",
            "resource.k8s.node.name",
            "resource.host.name",
            "host.name",
        ],
    );
    if host.is_empty() {
        line.map(|line| line.hostname.clone()).unwrap_or_default()
    } else {
        host
    }
}

/// oslo.log's own journal handler says these beside the line, and the line may leave them out
/// (`fillFromJournal`).
fn fill_from_journal(line: &mut OpenStackLogLine, attributes: &BTreeMap<String, String>) {
    let journal = |key: &str, limit: usize| cut(&read_record_string(attributes, &[key]), limit);
    let fill = |field: &mut String, key: &str, limit: usize| {
        if field.is_empty() {
            *field = journal(key, limit);
        }
    };
    fill(&mut line.logger, "journald.logger_name", MAX_LOGGER_LENGTH);
    fill(&mut line.level, "journald.logger_level", 16);
    fill(
        &mut line.request_id,
        "journald.request_id",
        MAX_ATTRIBUTE_LENGTH,
    );
    fill(
        &mut line.global_request_id,
        "journald.global_request_id",
        MAX_ATTRIBUTE_LENGTH,
    );
    fill(&mut line.user_id, "journald.user_id", MAX_ATTRIBUTE_LENGTH);
    fill(
        &mut line.user_name,
        "journald.user_name",
        MAX_ATTRIBUTE_LENGTH,
    );
    fill(
        &mut line.project_id,
        "journald.project_id",
        MAX_ATTRIBUTE_LENGTH,
    );
    fill(
        &mut line.project_name,
        "journald.project_name",
        MAX_ATTRIBUTE_LENGTH,
    );
}

fn holds_oslo_journal_fields(attributes: &BTreeMap<String, String>) -> bool {
    !read_record_string(
        attributes,
        &["journald.logger_name", "journald.logger_level"],
    )
    .is_empty()
}

/// `setIfPresent`.
fn set_if_present(attributes: &mut BTreeMap<String, String>, key: &str, value: &str) {
    if !value.is_empty() {
        attributes.insert(key.to_string(), cut(value, MAX_ATTRIBUTE_LENGTH));
    }
}

struct ParsedOpenStackSource {
    body: String,
    was_cut: bool,
    removed_attributes: Vec<String>,
    line: Option<OpenStackLogLine>,
    notification: Option<Value>,
}

fn parse_openstack_log_source(
    record: &BTreeMap<String, String>,
    body: &str,
) -> ParsedOpenStackSource {
    let mut removed_attributes = Vec::new();
    let mut source = body.to_string();

    // oslo.log's journal handler keeps a traceback beside the line. It belongs in the body,
    // which holds it already when the line's format wrote it, as the default format does.
    if let Some(exception) = record
        .get("journald.exception_info")
        .filter(|exception| !exception.is_empty())
    {
        if !source.contains(TRACEBACK_START) {
            source = if source.is_empty() {
                exception.clone()
            } else {
                format!("{source}\n{exception}")
            };
        }
        removed_attributes.push("journald.exception_info".to_string());
    }

    let was_cut = source.len() > MAX_OPENSTACK_LOG_BODY_LENGTH;
    if was_cut {
        source = cut_whole(&source, MAX_OPENSTACK_LOG_BODY_LENGTH).to_string();
    }

    // JSON is read as it was written, and its secrets taken out field by field.
    let written = strip_ansi_codes(&source);
    let mut body = scrub_openstack_secrets_cut(&written, was_cut);
    let mut line: Option<OpenStackLogLine> = None;
    let mut notification: Option<Value> = None;
    let mut raw_message = String::new();

    if written.starts_with('{') {
        let parsed: Option<Map<String, Value>> = match serde_json::from_str(&written) {
            Ok(Value::Object(parsed)) => Some(parsed),
            _ => None,
        };
        if let Some(parsed) = parsed {
            if parsed.get("event_type").is_some_and(Value::is_string) {
                let cleaned = remove_openstack_secret_fields(&Value::Object(parsed), 0);
                body = cleaned.to_string();
                notification = Some(cleaned);
                line = Some(OpenStackLogLine::empty(OpenStackLogFormat::Notification));
            } else if let Some((json_line, json_body, written_message)) = read_oslo_json(&parsed) {
                line = Some(json_line);
                body = json_body;
                raw_message = written_message;
            }
        }
    } else {
        line = read_openstack_log_line(&body);
        if let Some(read) = line
            .as_ref()
            .filter(|read| read.logger.starts_with(NOTIFICATION_LOGGER_PREFIX))
        {
            // Its fields come from the line with its secrets gone, and its JSON from before that.
            raw_message = if body == written {
                read.message.clone()
            } else {
                read_openstack_log_line(&written)
                    .map_or_else(|| read.message.clone(), |as_written| as_written.message)
            };
        }
    }

    if line.is_none() && holds_oslo_journal_fields(record) {
        let mut journal_line = OpenStackLogLine::empty(OpenStackLogFormat::Oslo);
        journal_line.message = body.clone();
        line = Some(journal_line);
        raw_message = written;
    }
    if let Some(line) = line.as_mut() {
        fill_from_journal(line, record);
    }

    let logger = line
        .as_ref()
        .map(|line| line.logger.clone())
        .unwrap_or_default();
    if let Some(read_line) = line
        .as_ref()
        .filter(|_| notification.is_none() && logger.starts_with(NOTIFICATION_LOGGER_PREFIX))
    {
        let message = if raw_message.is_empty() {
            &read_line.message
        } else {
            &raw_message
        };
        if let Some(read) = read_notification_message(message) {
            // The line as it came, with its fields replaced by what may be kept. A line's
            // message is what it ends with. oslo.log's JSON formatter has none around it.
            body = if read_line.format == OpenStackLogFormat::OsloJson {
                format!("{}{}", read.text, read.rest)
            } else {
                let kept = body.len().saturating_sub(read_line.message.len());
                format!("{}{}{}", &body[..kept], read.text, read.rest)
            };
            notification = Some(read.parsed);
        }
    }

    if let Some(line) = line.as_mut() {
        if line.instance_id.is_empty() && notification.is_none() {
            let mentioned = find_instance_mention(&line.message);
            if !mentioned.is_empty() {
                line.instance_id = mentioned;
            }
        }
    }

    ParsedOpenStackSource {
        body,
        was_cut,
        removed_attributes,
        line,
        notification,
    }
}

fn stamp_line_attributes(
    line: &OpenStackLogLine,
    logger: &str,
    body: &str,
    event: Option<&OpenStackEvent>,
    attributes: &mut BTreeMap<String, String>,
) -> Option<i32> {
    let from_event = |read: fn(&OpenStackEvent) -> &str| event.map(read).unwrap_or("");
    set_if_present(attributes, attribute::LOGGER, logger);
    set_if_present(attributes, attribute::LEVEL, &line.level);
    let request_id = if line.request_id.is_empty() {
        from_event(|event| &event.request_id).to_string()
    } else {
        line.request_id.clone()
    };
    set_if_present(attributes, attribute::REQUEST_ID, &request_id);
    set_if_present(
        attributes,
        attribute::GLOBAL_REQUEST_ID,
        &line.global_request_id,
    );
    let root = if line.global_request_id.is_empty() {
        &request_id
    } else {
        &line.global_request_id
    };
    set_if_present(attributes, attribute::REQUEST_ROOT_ID, root);
    let or_event = |own: &str, read: fn(&OpenStackEvent) -> &str| {
        if own.is_empty() {
            from_event(read).to_string()
        } else {
            own.to_string()
        }
    };
    set_if_present(
        attributes,
        attribute::USER_ID,
        &or_event(&line.user_id, |event| &event.user_id),
    );
    set_if_present(attributes, attribute::USER_NAME, &line.user_name);
    set_if_present(
        attributes,
        attribute::PROJECT_ID,
        &or_event(&line.project_id, |event| &event.project_id),
    );
    set_if_present(attributes, attribute::PROJECT_NAME, &line.project_name);
    set_if_present(
        attributes,
        attribute::INSTANCE_ID,
        &or_event(&line.instance_id, |event| &event.instance_id),
    );

    let level = match event {
        Some(event) if line.level.is_empty() => event.priority.clone(),
        _ => line.level.clone(),
    };
    let upper = level.to_uppercase();
    // A TRACE line with no [context] is a traceback's own line, in the format oslo.log's
    // exception prefix once wrote. With one, it is oslo.log's lowest level.
    let stamped_severity = severity_of_level(&upper).map(|known| {
        if level == "TRACE" && line.request_id.is_empty() && line.format == OpenStackLogFormat::Oslo
        {
            17
        } else {
            known
        }
    });
    if let Some(signal) = read_openstack_log_signal(&upper, body) {
        attributes.insert(attribute::SIGNAL.to_string(), signal.to_string());
    }
    if is_health_check_line(line) {
        attributes.insert(
            attribute::NOISE.to_string(),
            OPENSTACK_LOG_NOISE_HEALTH_CHECK.to_string(),
        );
    }
    stamped_severity
}

fn stamp_event_attributes(event: &OpenStackEvent, attributes: &mut BTreeMap<String, String>) {
    attributes.insert(
        event_attribute::TYPE.to_string(),
        cut(&event.event_type, MAX_ATTRIBUTE_LENGTH),
    );
    set_if_present(attributes, event_attribute::PRIORITY, &event.priority);
    attributes.insert(
        event_attribute::OUTCOME.to_string(),
        event.outcome.as_str().to_string(),
    );
    attributes.insert(
        event_attribute::IMPORTANCE.to_string(),
        event.importance.as_str().to_string(),
    );
    set_if_present(attributes, event_attribute::PUBLISHER, &event.publisher);
    set_if_present(attributes, event_attribute::MESSAGE_ID, &event.message_id);
    if !event.reason.is_empty() {
        attributes.insert(event_attribute::REASON.to_string(), event.reason.clone());
    }
    set_if_present(attributes, event_attribute::EXCEPTION, &event.exception);
    if let Some(failure) = event.failure {
        attributes.insert(
            event_attribute::FAILURE.to_string(),
            failure.as_str().to_string(),
        );
    }
    if let Some(part) = event.part.as_ref() {
        attributes.insert(
            event_attribute::PART_KIND.to_string(),
            part.kind.to_string(),
        );
        set_if_present(attributes, event_attribute::PART_ID, &part.id);
        set_if_present(attributes, event_attribute::PART_NAME, &part.name);
    }
}

/// Reads one record of an OpenStack cloud (`stampOpenStackLogRecord`): what it says as
/// attributes, the severity it is stored with, its body with its secrets gone, and the event it
/// holds if it is a notification. A record it cannot read keeps what it came with, its secrets
/// gone.
pub fn stamp_openstack_log_record(
    record: &BTreeMap<String, String>,
    body: &str,
    severity_number: i32,
) -> OpenStackLogStamp {
    let ParsedOpenStackSource {
        body,
        was_cut,
        removed_attributes,
        line,
        notification,
    } = parse_openstack_log_source(record, body);

    let logger = line
        .as_ref()
        .map(|line| line.logger.clone())
        .unwrap_or_default();

    let event = notification.as_ref().and_then(|message| {
        let field = |read: fn(&OpenStackLogLine) -> &str| line.as_ref().map(read).unwrap_or("");
        read_notification(
            message,
            &LineContext {
                instance_id: field(|line| &line.instance_id),
                request_id: field(|line| &line.request_id),
                user_id: field(|line| &line.user_id),
                project_id: field(|line| &line.project_id),
                line_time: line.as_ref().and_then(|line| line.time),
            },
        )
    });

    let mut attributes = BTreeMap::new();
    // An unread line is still somebody's, from what said who wrote it.
    let record_service = read_record_service(record);
    let service = if !record_service.is_empty() {
        record_service
    } else if let Some(event) = event
        .as_ref()
        .filter(|event| !event.publisher_service.is_empty())
    {
        event.publisher_service.clone()
    } else {
        get_component(&logger).to_string()
    };
    let record_host = read_record_host(record, line.as_ref());
    let host = if record_host.is_empty() {
        event
            .as_ref()
            .map(|event| event.host.clone())
            .unwrap_or_default()
    } else {
        record_host
    };
    let host = short_host_name(&host).to_string();

    set_if_present(&mut attributes, attribute::SERVICE, &service);
    let component_of = if service.is_empty() {
        &logger
    } else {
        &service
    };
    set_if_present(
        &mut attributes,
        attribute::COMPONENT,
        get_component(component_of),
    );
    set_if_present(&mut attributes, attribute::HOST, &host);
    attributes.insert(
        attribute::FORMAT.to_string(),
        line.as_ref()
            .map_or(OpenStackLogFormat::Other, |line| line.format)
            .as_str()
            .to_string(),
    );

    let mut stamped_severity = line.as_ref().and_then(|line| {
        stamp_line_attributes(line, &logger, &body, event.as_ref(), &mut attributes)
    });

    if line.is_none() && is_uwsgi_request_line(&body) && is_health_check_message(&body) {
        attributes.insert(
            attribute::NOISE.to_string(),
            OPENSTACK_LOG_NOISE_HEALTH_CHECK.to_string(),
        );
    }

    if stamped_severity.is_none() && severity_number == 0 {
        stamped_severity =
            severity_of_priority(&read_record_string(record, &["journald.priority"]));
    }

    if let Some(event) = event.as_ref() {
        stamp_event_attributes(event, &mut attributes);
    }

    let time = event
        .as_ref()
        .and_then(|event| event.time)
        .or_else(|| line.as_ref().and_then(|line| line.time));
    OpenStackLogStamp {
        attributes,
        removed_attributes,
        severity_number: stamped_severity,
        time,
        // Written last: nothing that reads a value can take it for one, or take it away.
        body: if was_cut {
            format!("{body}{TRUNCATED_NOTE}")
        } else {
            body
        },
        event,
    }
}

#[cfg(test)]
mod tests {
    //! Node's `OpenStackLogs.test.ts`, case by case.

    use super::*;
    use crate::special_logs::is_openstack_log_record;
    use serde_json::json;

    const INSTANCE: &str = "1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9f0";
    const USER: &str = "0123456789abcdef0123456789abcdef";
    const PROJECT: &str = "fedcba9876543210fedcba9876543210";
    const REQUEST: &str = "req-2d6c83a1-8d7d-4f53-a5a2-5cf0f9a5e0c1";
    const GLOBAL: &str = "req-a3f19c06-14e8-4a0c-9c9d-1a7b0d5a3e22";
    const SCRUBBED: &str = "[REDACTED]";

    fn line_of(text: &str) -> OpenStackLogLine {
        read_openstack_log_line(text).unwrap_or_else(|| OpenStackLogLine {
            logger: "<not read>".to_string(),
            ..OpenStackLogLine::default()
        })
    }

    fn stamp(body: &str) -> OpenStackLogStamp {
        stamp_with(&[], body)
    }

    fn stamp_with(attributes: &[(&str, &str)], body: &str) -> OpenStackLogStamp {
        let record: BTreeMap<String, String> = attributes
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        stamp_openstack_log_record(&record, body, 0)
    }

    fn said<'a>(stamp: &'a OpenStackLogStamp, key: &str) -> Option<&'a str> {
        stamp.attributes.get(key).map(String::as_str)
    }

    #[test]
    fn a_loggers_name_may_hold_a_colon_and_does_not_end_in_one() {
        assert_eq!(
            line_of(&format!(
                "INFO oslo.messaging.notification.identity.OS-TRUST:trust.created [None {REQUEST} admin admin] {{}}"
            ))
            .logger,
            "oslo.messaging.notification.identity.OS-TRUST:trust.created"
        );
        assert_eq!(read_openstack_log_line("ERROR something: went wrong"), None);
        assert_eq!(
            read_openstack_log_line("INFO nova.compute: it happened"),
            None
        );
        assert_eq!(line_of("INFO nova.compute").logger, "nova.compute");
    }

    #[test]
    fn a_line_in_oslo_logs_default_format_holds_every_field_its_format_names() {
        let line = line_of(&format!(
            "2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager [{GLOBAL} {REQUEST} {USER} {PROJECT} - - default default] [instance: {INSTANCE}] Failed to build"
        ));
        assert_eq!(line.format, OpenStackLogFormat::Oslo);
        assert_eq!(
            line.time.map(|time| time.to_rfc3339()),
            Some("2026-10-30T10:00:00.123+00:00".to_string())
        );
        assert_eq!(line.process_id, "1234");
        assert_eq!(line.level, "ERROR");
        assert_eq!(line.logger, "nova.compute.manager");
        assert_eq!(line.global_request_id, GLOBAL);
        assert_eq!(line.request_id, REQUEST);
        assert_eq!(line.user_id, USER);
        assert_eq!(line.project_id, PROJECT);
        assert_eq!(line.instance_id, INSTANCE);
        assert_eq!(line.message, "Failed to build");

        let none = line_of(&format!(
            "2026-10-30 10:00:00.123 1234 INFO nova.api [None {REQUEST} {USER} {PROJECT} - - default default] Started"
        ));
        assert_eq!(
            (none.global_request_id.as_str(), none.request_id.as_str()),
            ("", REQUEST)
        );
        let dash =
            line_of("2026-10-30 10:00:00.123 1234 INFO nova.compute.manager [-] Periodic task");
        assert_eq!((dash.request_id.as_str(), dash.user_id.as_str()), ("", ""));
        assert_eq!(dash.message, "Periodic task");
        let before = line_of(&format!(
            "2026-10-30 10:00:00.123 1234 INFO cinder.volume.manager [{REQUEST} {USER} {PROJECT} - - -] Created"
        ));
        assert_eq!(
            (
                before.request_id.as_str(),
                before.user_id.as_str(),
                before.project_id.as_str()
            ),
            (REQUEST, USER, PROJECT)
        );
    }

    #[test]
    fn a_stack_traces_line_and_the_instances_prefix_read_as_oslo_writes_them() {
        let trace = line_of(&format!(
            "2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager [instance: {INSTANCE}] Traceback (most recent call last):"
        ));
        assert_eq!(
            (trace.instance_id.as_str(), trace.request_id.as_str()),
            (INSTANCE, "")
        );
        assert_eq!(trace.message, "Traceback (most recent call last):");
        let run_in = line_of(&format!(
            "2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager [instance: {INSTANCE}]Traceback"
        ));
        assert_eq!(
            (run_in.instance_id.as_str(), run_in.message.as_str()),
            (INSTANCE, "Traceback")
        );
        let no_uuid = line_of(
            "2026-10-30 10:00:00.123 1234 INFO nova.compute.manager [-] [instance: none of it] Text",
        );
        assert_eq!(no_uuid.instance_id, "");
        assert_eq!(no_uuid.message, "[instance: none of it] Text");
        let two_lines = line_of(&format!(
            "2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager [{GLOBAL} {REQUEST} - - - - - -] Failed\n2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager Traceback"
        ));
        assert_eq!(two_lines.request_id, REQUEST);
        assert!(two_lines.message.contains("Failed\n") && two_lines.message.contains("Traceback"));
    }

    #[test]
    fn a_line_as_devstack_writes_it_to_the_journal_has_names_and_its_colours_go() {
        let line = line_of(&format!(
            "ERROR nova.compute.manager [None {REQUEST} demo admin] [instance: {INSTANCE}] Failed"
        ));
        assert_eq!(line.time, None);
        assert_eq!(line.process_id, "");
        assert_eq!(line.level, "ERROR");
        assert_eq!(line.request_id, REQUEST);
        // %(project_name)s %(user_name)s: the project comes first.
        assert_eq!(
            (line.project_name.as_str(), line.user_name.as_str()),
            ("demo", "admin")
        );
        assert_eq!((line.user_id.as_str(), line.project_id.as_str()), ("", ""));

        let coloured = stamp(&format!(
            "\u{1b}[01;31mERROR nova.compute.manager [\u{1b}[01;36mNone {REQUEST} \u{1b}[00;36mdemo admin\u{1b}[01;31m] \u{1b}[01;35m[instance: {INSTANCE}] \u{1b}[01;31mFailed\u{1b}[00m"
        ));
        assert!(!coloured.body.contains('\u{1b}'));
        assert_eq!(said(&coloured, attribute::LEVEL), Some("ERROR"));
        assert_eq!(said(&coloured, attribute::REQUEST_ID), Some(REQUEST));
        assert_eq!(said(&coloured, attribute::INSTANCE_ID), Some(INSTANCE));
        assert_eq!(coloured.severity_number, Some(17));
    }

    #[test]
    fn lines_that_are_not_oslo_logs_read_as_nothing() {
        for text in [
            "",
            "plain words",
            "INFO",
            "2026-10-30 10:00:00.123",
            "2026-10-30 10:00:00.123 ",
            "2026-10-30 10:00:00.123 abc INFO x [-] y",
            "NOTALEVEL nova.compute.manager [-] x",
            "[pid: 1234|app: 0|req: 1/1] 127.0.0.1 () {38 vars in 500 bytes} GET / => generated 0 bytes",
            "{\"not\": \"oslo\"}",
            "2026-10-30T10:00:00Z ERROR",
        ] {
            assert_eq!(read_openstack_log_line(text), None, "{text:?}");
        }
        let unread = stamp_with(
            &[("journald.unit", "devstack@n-cpu.service")],
            "a sentence from uWSGI",
        );
        assert_eq!(unread.body, "a sentence from uWSGI");
        assert_eq!(said(&unread, attribute::FORMAT), Some("other"));
        assert_eq!(said(&unread, attribute::SERVICE), Some("nova-compute"));
    }

    fn oslo_json() -> Value {
        json!({
            "message": "Failed to build",
            "msg": "Failed to build %s",
            "args": ["hunter2-should-not-stay"],
            "levelname": "ERROR",
            "name": "nova.compute.manager",
            "process": 1234,
            "hostname": "compute-01.example.internal",
            "created": 1_793_354_400.5,
            "context": {
                "request_id": REQUEST,
                "global_request_id": GLOBAL,
                "user": USER,
                "user_name": "admin",
                "project": PROJECT,
                "project_name": "demo",
                "auth_token": "gAAAAABlooks-like-a-token-of-sufficient-length-yes",
            },
            "extra": { "instance": { "uuid": INSTANCE } },
            "traceback": ["Traceback (most recent call last):", "ValueError: nope"],
        })
    }

    fn oslo_json_with(changes: Value) -> String {
        let mut record = oslo_json();
        for (key, value) in changes.as_object().into_iter().flatten() {
            record[key] = value.clone();
        }
        record.to_string()
    }

    #[test]
    fn a_line_with_oslo_logs_json_formatter_reads_its_fields() {
        let read = stamp(&oslo_json().to_string());
        assert_eq!(said(&read, attribute::FORMAT), Some("oslo-json"));
        assert_eq!(said(&read, attribute::REQUEST_ID), Some(REQUEST));
        assert_eq!(said(&read, attribute::GLOBAL_REQUEST_ID), Some(GLOBAL));
        assert_eq!(said(&read, attribute::USER_ID), Some(USER));
        assert_eq!(said(&read, attribute::USER_NAME), Some("admin"));
        assert_eq!(said(&read, attribute::PROJECT_NAME), Some("demo"));
        assert_eq!(said(&read, attribute::INSTANCE_ID), Some(INSTANCE));
        assert_eq!(said(&read, attribute::HOST), Some("compute-01"));
        assert_eq!(read.severity_number, Some(17));
        assert_eq!(
            read.time.map(|time| time.timestamp_millis()),
            Some(1_793_354_400_500)
        );
        // The message and its traceback are one body, and what was only logged as values goes.
        assert_eq!(
            read.body,
            "Failed to build\nTraceback (most recent call last):\nValueError: nope"
        );
        assert!(!read.body.contains("hunter2-should-not-stay") && !read.body.contains("gAAAA"));
    }

    #[test]
    fn a_json_lines_summary_secrets_and_notification_read_as_node_read_them() {
        let summary = stamp(&oslo_json_with(json!({
            "message": "Error during ComputeManager._instance_usage_audit",
            "error_summary": "oslo_messaging.exceptions.MessagingTimeout: Timed out waiting for a reply to message ID abc",
            "traceback": null,
        })));
        assert_eq!(
            summary.body,
            "Error during ComputeManager._instance_usage_audit: oslo_messaging.exceptions.MessagingTimeout: Timed out waiting for a reply to message ID abc"
        );
        assert_eq!(
            said(&summary, attribute::SIGNAL),
            Some("rabbitmq-connection-lost")
        );
        let empty = stamp(&oslo_json_with(
            json!({ "error_summary": "", "traceback": null }),
        ));
        assert_eq!(empty.body, "Failed to build");

        // A message ending in a secret's name reads as itself, with nothing after it.
        let ending = stamp(
            &json!({
                "message": "keystone_authtoken.memcache_password = ",
                "levelname": "DEBUG",
                "name": "uwsgi",
                "context": { "request_id": REQUEST },
            })
            .to_string(),
        );
        assert_eq!(said(&ending, attribute::FORMAT), Some("oslo-json"));
        assert_eq!(said(&ending, attribute::LEVEL), Some("DEBUG"));
        assert_eq!(said(&ending, attribute::REQUEST_ID), Some(REQUEST));
        assert_eq!(ending.body, "keystone_authtoken.memcache_password = ");

        let long_token = format!("validating gAAAAABl{}hunter2", "a".repeat(100));
        for message in [
            "connecting with password=hunter2",
            "transport_url=rabbit://u:hunter2@host:5672/",
            long_token.as_str(),
        ] {
            let read = stamp(&oslo_json_with(
                json!({ "message": message, "traceback": null }),
            ));
            assert_eq!(said(&read, attribute::FORMAT), Some("oslo-json"));
            assert!(!read.body.contains("hunter2"), "{message}: {}", read.body);
        }
        let traceback = stamp(&oslo_json_with(json!({
            "traceback": ["Traceback (most recent call last):", "password=hunter2"],
        })));
        assert!(traceback.body.contains("Traceback") && !traceback.body.contains("hunter2"));

        let notification = stamp(
            &json!({
                "message": json!({
                    "event_type": "instance.reboot.end",
                    "priority": "INFO",
                    "publisher_id": "nova-compute:compute-01",
                    "timestamp": "2026-10-30 10:00:00.654321",
                    "payload": { "nova_object.data": {
                        "uuid": INSTANCE, "display_name": "web-1", "request_id": REQUEST,
                    } },
                })
                .to_string(),
                "levelname": "INFO",
                "name": "oslo.messaging.notification.instance.reboot.end",
                "context": { "request_id": REQUEST },
            })
            .to_string(),
        );
        assert_eq!(
            notification
                .event
                .as_ref()
                .map(|event| event.event_type.as_str()),
            Some("instance.reboot.end")
        );
        assert_eq!(said(&notification, attribute::FORMAT), Some("oslo-json"));
        let body: Value = serde_json::from_str(&notification.body).unwrap_or_default();
        assert_eq!(body["event_type"], "instance.reboot.end");
    }

    #[test]
    fn oslo_logs_journal_handler_fills_what_the_line_leaves_out() {
        let read = stamp_with(
            &[
                ("journald.unit", "nova-compute.service"),
                ("journald.logger_name", "nova.compute.manager"),
                ("journald.logger_level", "ERROR"),
                ("journald.request_id", REQUEST),
                ("journald.global_request_id", GLOBAL),
                ("journald.project_id", PROJECT),
                ("journald.project_name", "demo"),
                ("journald.user_id", USER),
                ("journald.user_name", "admin"),
                ("journald.hostname", "compute-01.example.internal"),
                (
                    "journald.exception_info",
                    "Traceback (most recent call last):\nValueError",
                ),
            ],
            "Failed to build",
        );
        assert_eq!(said(&read, attribute::LOGGER), Some("nova.compute.manager"));
        assert_eq!(said(&read, attribute::LEVEL), Some("ERROR"));
        assert_eq!(said(&read, attribute::REQUEST_ID), Some(REQUEST));
        assert_eq!(said(&read, attribute::GLOBAL_REQUEST_ID), Some(GLOBAL));
        assert_eq!(said(&read, attribute::REQUEST_ROOT_ID), Some(GLOBAL));
        assert_eq!(said(&read, attribute::HOST), Some("compute-01"));
        assert_eq!(said(&read, attribute::SERVICE), Some("nova-compute"));
        // The traceback belongs in the body, and does not stay beside it too.
        assert_eq!(
            read.body,
            "Failed to build\nTraceback (most recent call last):\nValueError"
        );
        assert_eq!(read.removed_attributes, ["journald.exception_info"]);
        assert_eq!(read.severity_number, Some(17));

        let holding = format!(
            "2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager [None {REQUEST} {USER} {PROJECT} - - default default] Failed\n2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager Traceback (most recent call last):\n2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager ValueError"
        );
        let twice = stamp_with(
            &[
                ("journald.logger_name", "nova.compute.manager"),
                (
                    "journald.exception_info",
                    "Traceback (most recent call last):\nValueError",
                ),
            ],
            &holding,
        );
        assert_eq!(twice.body, holding);
        assert_eq!(twice.removed_attributes, ["journald.exception_info"]);
        let alone = stamp_with(
            &[
                ("journald.logger_name", "nova.compute.manager"),
                ("journald.exception_info", "ValueError: nope"),
            ],
            "",
        );
        assert_eq!(alone.body, "ValueError: nope");
        let priority = stamp_with(&[("journald.priority", "3")], "free text");
        assert_eq!(priority.severity_number, Some(17));
    }

    #[test]
    fn the_request_every_line_of_a_build_shares() {
        let global = stamp(&format!(
            "2026-10-30 10:00:00.123 1234 INFO neutron.wsgi [{GLOBAL} {REQUEST} - - - - - -] Port"
        ));
        assert_eq!(said(&global, attribute::REQUEST_ROOT_ID), Some(GLOBAL));
        let own = stamp(&format!(
            "2026-10-30 10:00:00.123 1234 INFO nova.api [None {REQUEST} - - - - - -] Boot"
        ));
        assert_eq!(said(&own, attribute::REQUEST_ROOT_ID), Some(REQUEST));
        assert_eq!(said(&own, attribute::GLOBAL_REQUEST_ID), None);
        let none = stamp("2026-10-30 10:00:00.123 1234 INFO nova.compute.manager [-] Periodic");
        assert_eq!(said(&none, attribute::REQUEST_ROOT_ID), None);
    }

    #[test]
    fn an_instance_named_in_a_line_with_no_prefix_for_it() {
        for message in [
            format!("Binding port for instance {INSTANCE}"),
            format!("instance_uuid={INSTANCE} volume attached"),
            format!("{{'instance_id': '{INSTANCE}'}}"),
            format!("Instance {INSTANCE} is gone"),
            format!(
                "Sending events: [{{'server_uuid': '{INSTANCE}', 'name': 'network-vif-plugged'}}]"
            ),
            format!("Port updated, device_id={INSTANCE}"),
            format!("Allocations for consumer {INSTANCE} deleted"),
            format!("Starting to schedule for instances: ['{INSTANCE}']"),
        ] {
            let read = stamp(&format!(
                "2026-10-30 10:00:00.123 1234 INFO neutron.plugins.ml2 [-] {message}"
            ));
            assert_eq!(
                said(&read, attribute::INSTANCE_ID),
                Some(INSTANCE),
                "{message}"
            );
        }
        let unnamed = stamp(&format!(
            "2026-10-30 10:00:00.123 1234 INFO neutron.plugins.ml2 [-] Port {INSTANCE} bound"
        ));
        assert_eq!(said(&unnamed, attribute::INSTANCE_ID), None);
    }

    #[test]
    fn who_wrote_it() {
        for (unit, service) in [
            ("devstack@n-cpu.service", "nova-compute"),
            ("devstack@n-sch.service", "nova-scheduler"),
            ("devstack@n-cond-cell1.service", "nova-conductor"),
            ("devstack@n-super-cond.service", "nova-conductor"),
            ("devstack@n-api.service", "nova-api"),
            ("devstack@q-svc.service", "neutron-server"),
            ("devstack@neutron-api.service", "neutron-server"),
            ("devstack@c-vol.service", "cinder-volume"),
            ("devstack@keystone.service", "keystone"),
            ("devstack@g-api.service", "glance-api"),
            ("nova-compute.service", "nova-compute"),
            ("neutron-server.service", "neutron-server"),
            ("keystone-wsgi-public.service", "keystone"),
            ("nova-api-os-compute.service", "nova-api"),
        ] {
            assert_eq!(get_openstack_service_of_unit(unit), service, "{unit}");
        }
        for (file, service) in [
            ("/var/log/kolla/nova/nova-compute.log", "nova-compute"),
            (
                "/var/log/kolla/neutron/neutron-server.log",
                "neutron-server",
            ),
            (
                "/var/log/kolla/keystone/keystone-wsgi-public.log",
                "keystone",
            ),
            ("nova-api-wsgi.log", "nova-api"),
            (
                "/var/log/kolla/nova/<frozen importlib._bootstrap>.log",
                "nova",
            ),
            (
                "/var/log/kolla/keystone/<frozen importlib._bootstrap>.log",
                "keystone",
            ),
            ("<frozen importlib._bootstrap>.log", ""),
            ("/var/log/kolla/nova/privsep-helper.log", "privsep-helper"),
        ] {
            assert_eq!(get_openstack_service_of_file(file), service, "{file}");
        }
        let pod = stamp_with(
            &[
                ("resource.k8s.container.name", "nova-compute"),
                ("resource.k8s.node.name", "node-1.example.internal"),
            ],
            "2026-10-30 10:00:00.123 1234 INFO nova.compute.manager [-] Started",
        );
        assert_eq!(said(&pod, attribute::SERVICE), Some("nova-compute"));
        assert_eq!(said(&pod, attribute::HOST), Some("node-1"));
        let component = stamp_with(
            &[("journald.unit", "devstack@q-svc.service")],
            "2026-10-30 10:00:00.123 1234 INFO neutron.wsgi [-] Started",
        );
        assert_eq!(said(&component, attribute::COMPONENT), Some("neutron"));
    }

    #[test]
    fn the_failures_every_operator_knows_by_their_words() {
        for (level, text, signal) in [
            ("ERROR", "Failed to schedule instances: No valid host was found. There are not enough hosts available.", "no-valid-host"),
            ("ERROR", "nova.exception.NoValidHost: x", "no-valid-host"),
            ("ERROR", "AMQP server on 10.0.0.11:5672 is unreachable: [Errno 111] ECONNREFUSED. Trying again in 1 seconds.", "rabbitmq-connection-lost"),
            ("ERROR", "oslo_messaging.exceptions.MessagingTimeout: Timed out waiting for a reply to message ID 1", "rabbitmq-connection-lost"),
            ("ERROR", "ERROR oslo.messaging._drivers.impl_rabbit [None req-a None None] Connection failed: [Errno 111] ECONNREFUSED (retrying in 1.0 seconds): ConnectionRefusedError: [Errno 111] ECONNREFUSED", "rabbitmq-connection-lost"),
            ("ERROR", "ERROR oslo.messaging._drivers.impl_rabbit [-] Connection failed: timed out (retrying in 2.0 seconds): socket.timeout: timed out", "rabbitmq-connection-lost"),
            ("ERROR", "Unable to connect to AMQP server on 192.0.2.10:5672 after inf tries: Basic.publish: (404) NOT_FOUND", "rabbitmq-connection-lost"),
            ("WARNING", "SQL connection failed. 10 attempts left.", "database-connection-lost"),
            ("WARNING", "Lost connection to MySQL server during query", "database-connection-lost"),
            ("ERROR", "oslo_db.exception.DBConnectionError: (pymysql.err.OperationalError)", "database-connection-lost"),
            ("WARNING", "Identity response: Authorization failed. Failed to validate token", "token-validation-failing"),
            ("ERROR", "This is not a recognized Fernet token gAAAAA", "token-validation-failing"),
        ] {
            assert_eq!(read_openstack_log_signal(level, text), Some(signal), "{text}");
        }
        for level in ["DEBUG", "INFO", "TRACE", "AUDIT"] {
            assert_eq!(
                read_openstack_log_signal(level, "No valid host was found"),
                None
            );
        }
        assert_eq!(
            read_openstack_log_signal("ERROR", "AMQP server on host"),
            None
        );
        assert_eq!(read_openstack_log_signal("ERROR", "x is unreachable"), None);
        assert_eq!(read_openstack_log_signal("ERROR", "Disk is full"), None);
        assert_eq!(
            read_openstack_log_signal(
                "ERROR",
                "ERROR nova.virt.libvirt.host [-] Connection failed: to the hypervisor"
            ),
            None
        );
        let whole = stamp(&format!(
            "2026-10-30 10:00:00.123 1234 ERROR nova.conductor.manager [{GLOBAL} {REQUEST} - - - - - -] [instance: {INSTANCE}] Failed to schedule instances: nova.exception_Remote.NoValidHost_Remote: No valid host was found."
        ));
        assert_eq!(said(&whole, attribute::SIGNAL), Some("no-valid-host"));
    }

    #[test]
    fn a_load_balancers_check_of_an_api_is_noise() {
        for message in [
            "192.0.2.1 \"GET / HTTP/1.1\" status: 200 len: 123 time: 0.001",
            "192.0.2.1 \"GET /healthcheck HTTP/1.1\" status: 200",
            "\"HEAD / HTTP/1.0\" 200",
            "\"OPTIONS /healthz HTTP/1.0\" 200",
        ] {
            let read = stamp(&format!(
                "2026-10-30 10:00:00.123 1234 INFO nova.api.openstack.requestlog [-] {message}"
            ));
            assert_eq!(
                said(&read, attribute::NOISE),
                Some(OPENSTACK_LOG_NOISE_HEALTH_CHECK),
                "{message}"
            );
        }
        for line in [
            "INFO nova.api.openstack.requestlog [None req-a None None] 10.1.0.200 \"GET /compute/\" status: 200 len: 1 microversion: - time: 0.001",
            "INFO nova.api.openstack.requestlog [None req-a None None] 10.1.0.200 \"OPTIONS /compute/\" status: 200 len: 1 microversion: - time: 0.001",
            "INFO neutron.api.wsgi [-] 10.1.0.200 \"GET /networking/ HTTP/1.1\" status: 200 len: 1 time: 0.001",
            "INFO glance.api [-] 10.1.0.200 \"GET /image/healthcheck HTTP/1.1\" 200 2 0.001",
            "[pid: 90122|app: 0|req: 1/1] 10.1.0.200 () {56 vars in 1129 bytes} [Wed Nov  4 21:37:49 2026] GET / => generated 267 bytes in 3 msecs (HTTP/1.1 200) 5 headers in 209 bytes (1 switches on core 0)",
            "[pid: 90122|app: 0|req: 1/1] 10.1.0.200 () {56 vars in 1129 bytes} [Wed Nov  4 21:37:49 2026] OPTIONS /identity/ => generated 0 bytes in 3 msecs (HTTP/1.1 200) 5 headers in 209 bytes (1 switches on core 0)",
        ] {
            assert_eq!(said(&stamp(line), attribute::NOISE), Some(OPENSTACK_LOG_NOISE_HEALTH_CHECK), "{line}");
        }
        for line in [
            "[pid: 90122|app: 0|req: 1/1] 10.1.0.200 () {56 vars in 1129 bytes} [Wed Nov  4 21:37:49 2026] POST /identity/v3/auth/tokens => generated 2599 bytes in 1149 msecs (HTTP/1.1 201) 5 headers in 209 bytes (1 switches on core 0)",
            "A sentence that says ] GET / => with no uWSGI about it",
            "INFO nova.api.openstack.requestlog [None req-a None None] 10.1.0.200 \"GET /compute/v2.1/servers\" status: 200 len: 1 microversion: 2.90 time: 0.001",
            "INFO nova.api.openstack.requestlog [None req-a None None] 10.1.0.200 \"GET /other/\" status: 200 len: 1 microversion: - time: 0.001",
            "2026-10-30 10:00:00.123 1234 INFO nova.api [-] 192.0.2.1 \"GET /v2.1/servers HTTP/1.1\" status: 200",
            "2026-10-30 10:00:00.123 1234 ERROR nova.api [-] 192.0.2.1 \"GET / HTTP/1.1\" status: 500",
        ] {
            assert_eq!(said(&stamp(line), attribute::NOISE), None, "{line}");
        }
    }

    fn power_off() -> Value {
        json!({
            "message_id": "6d3e8f6b-9f4a-4d3d-9a6b-1f1b2a3c4d5e",
            "publisher_id": "nova-compute:compute-01",
            "event_type": "instance.power_off.end",
            "priority": "INFO",
            "timestamp": "2026-10-30 10:00:00.654321",
            "payload": {
                "nova_object.name": "InstanceActionPayload",
                "nova_object.data": {
                    "uuid": INSTANCE,
                    "display_name": "web-1",
                    "host": "compute-01",
                    "node": "compute-01.example.internal",
                    "state": "stopped",
                    "request_id": REQUEST,
                    "action_initiator_user": USER,
                    "action_initiator_project": PROJECT,
                },
            },
        })
    }

    fn as_line(notification: &Value) -> String {
        format!(
            "2026-10-30 10:00:01.000 1234 INFO oslo.messaging.notification.instance.power_off.end [{GLOBAL} {REQUEST} {USER} {PROJECT} - - default default] {notification}"
        )
    }

    #[test]
    fn a_notification_in_a_log_line_reads_as_an_event_dated_by_what_it_says() {
        let read = stamp(&as_line(&power_off()));
        let event = read.event.as_ref();
        assert_eq!(
            event.map(|event| event.event_type.as_str()),
            Some("instance.power_off.end")
        );
        assert_eq!(
            event
                .and_then(|event| event.part.as_ref())
                .map(|part| part.id.as_str()),
            Some(INSTANCE)
        );
        assert_eq!(
            read.time
                .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            Some("2026-10-30T10:00:00.654Z".to_string())
        );
        assert_eq!(
            said(&read, event_attribute::TYPE),
            Some("instance.power_off.end")
        );
        assert_eq!(said(&read, event_attribute::OUTCOME), Some("succeeded"));
        assert_eq!(said(&read, event_attribute::IMPORTANCE), Some("change"));
        assert_eq!(said(&read, attribute::INSTANCE_ID), Some(INSTANCE));
        assert_eq!(said(&read, attribute::REQUEST_ROOT_ID), Some(GLOBAL));

        // The same notification on its own, as a probe sends one.
        let own = stamp(&power_off().to_string());
        assert_eq!(said(&own, attribute::FORMAT), Some("notification"));
        assert_eq!(said(&own, attribute::REQUEST_ID), Some(REQUEST));
        assert_eq!(said(&own, attribute::SERVICE), Some("nova-compute"));
        assert_eq!(said(&own, attribute::HOST), Some("compute-01"));
        assert_eq!(said(&own, attribute::USER_ID), Some(USER));
        assert_eq!(own.severity_number, Some(9));

        let bad = stamp(
            "2026-10-30 10:00:00.123 1234 INFO oslo.messaging.notification.bad [-] {not json",
        );
        assert_eq!(bad.event, None);
        assert_eq!(
            said(&bad, attribute::LOGGER),
            Some("oslo.messaging.notification.bad")
        );
    }

    #[test]
    fn what_follows_a_notifications_json_stays_and_its_secrets_go() {
        for rest in [
            ": nova.exception.FlavorDiskSmallerThanImage: Flavor's disk is too small for requested image.",
            ": nova.exception.Foo: {'a': {'b': 1}}",
            " {{(pid=86917) notify /opt/stack/oslo_messaging/notify/_impl_log.py:43}}",
            " log_notify /opt/stack/oslo_messaging/notify/_impl_log.py:43",
        ] {
            let read = stamp(&format!("{}{rest}", as_line(&power_off())));
            assert_eq!(
                read.event.as_ref().map(|event| event.event_type.as_str()),
                Some("instance.power_off.end"),
                "{rest}"
            );
            assert!(read.body.ends_with(rest), "{rest}: {}", read.body);
            assert_eq!(said(&read, attribute::REQUEST_ROOT_ID), Some(GLOBAL));
        }
        let mut braces = power_off();
        braces["payload"] = json!({ "nova_object.data": {
            "uuid": INSTANCE, "display_name": "web } { \" \\ 1",
        } });
        let read = stamp(&format!(
            "2026-10-30 10:00:01.000 1234 INFO oslo.messaging.notification.instance.power_off.end [-] {braces} after"
        ));
        assert_eq!(
            read.event
                .as_ref()
                .and_then(|event| event.part.as_ref())
                .map(|part| part.name.as_str()),
            Some("web } { \" \\ 1")
        );
        assert!(read.body.ends_with(" after"));

        let after = stamp(&format!(
            "{}: failed with password=hunter2",
            as_line(&power_off())
        ));
        assert!(after.event.is_some() && !after.body.contains("hunter2"));
        let never_closes = stamp(
            "2026-10-30 10:00:01.000 1234 INFO oslo.messaging.notification.x [-] {\"event_type\": \"x\", \"adminPass\": \"hunter2\", \"payload\": {",
        );
        assert!(never_closes.event.is_none() && !never_closes.body.contains("hunter2"));

        let mut secrets = power_off();
        secrets["payload"] = json!({ "nova_object.data": {
            "uuid": INSTANCE,
            "display_name": "memcache_password = ",
            "admin_password": "hunter2",
            "note": "it held password=hunter3",
            "url": "rabbit://u:hunter4@host/",
        } });
        let read = stamp(&format!(
            "2026-10-30 10:00:01.000 1234 INFO oslo.messaging.notification.instance.power_off.end [-] {secrets}"
        ));
        assert_eq!(
            read.event
                .as_ref()
                .and_then(|event| event.part.as_ref())
                .map(|part| part.name.as_str()),
            Some("memcache_password =")
        );
        for secret in ["hunter2", "hunter3", "hunter4"] {
            assert!(!read.body.contains(secret), "{secret}");
        }

        let mut leaking = power_off();
        leaking["_context_auth_token"] = json!("abcdefgh-a-context-token");
        leaking["payload"]["user_data"] = json!("IyEvYmluL3NoIGVjaG8gc2VjcmV0");
        leaking["payload"]["adminPass"] = json!("the-new-password");
        let read = stamp(&format!(
            "2026-10-30 10:00:01.000 1234 INFO oslo.messaging.notification.instance.power_off.end [-] {leaking}"
        ));
        for secret in [
            "abcdefgh-a-context-token",
            "IyEvYmluL3NoIGVjaG8gc2VjcmV0",
            "the-new-password",
        ] {
            assert!(!read.body.contains(secret), "{secret}");
        }
        assert!(read.body.contains("instance.power_off.end"));
        assert!(read.body.contains("2026-10-30 10:00:01.000 1234 INFO"));
    }

    #[test]
    fn secrets_go_on_the_way_through() {
        let token = format!("token gAAAAABl{} on the line", "a".repeat(180));
        for message in [
            token.as_str(),
            "POST /v3/auth/tokens {\"password\": \"the-password\"}",
            "transport_url=rabbit://stackrabbit:the-password@host:5672/",
        ] {
            let read = stamp(&format!(
                "2026-10-30 10:00:00.123 1234 DEBUG nova.api [-] {message}"
            ));
            assert!(!read.body.contains("the-password"), "{}", read.body);
            assert!(!read.body.contains(&format!("gAAAAABl{}", "a".repeat(100))));
            assert!(read.body.contains(SCRUBBED), "{}", read.body);
        }
        let unread = stamp(&format!(
            "free text password=the-password and gAAAAABl{}",
            "a".repeat(100)
        ));
        assert!(!unread.body.contains("the-password") && !unread.body.contains("gAAAAABl"));
    }

    #[test]
    fn a_record_longer_than_is_kept_is_cut_and_says_so() {
        let max = MAX_OPENSTACK_LOG_BODY_LENGTH;
        let cut = stamp(&format!("INFO nova.api [-] {}", "x".repeat(max + 100)));
        assert!(cut.body.len() < max + 100);
        assert!(cut.body.ends_with("(truncated by OneUptime)"));
        for body in [
            "x".repeat(max + 100),
            format!("password={}", "x".repeat(max + 100)),
            format!("password='{}", "x".repeat(max + 100)),
            format!("-----BEGIN PRIVATE KEY-----\n{}", "x".repeat(max + 100)),
        ] {
            let read = stamp(&body);
            assert!(read.body.ends_with("(truncated by OneUptime)"));
            assert!(read.body.len() <= max + 100);
        }
        let long_secret = stamp(&format!("password={}", "x".repeat(max * 2)));
        assert!(!long_secret.body.contains("xxxx"));
        let in_url = stamp(&format!(
            "{} rabbit://user:{}@host:5672/",
            "a".repeat(max - 30),
            "s".repeat(100)
        ));
        assert!(
            !in_url.body.contains("sss"),
            "the cut fell inside the URL's password"
        );
        assert!(in_url.body.ends_with("(truncated by OneUptime)"));
        let halves = stamp(&format!("{}\u{1f600} more", "a".repeat(max - 1)));
        assert_eq!(
            halves.body,
            format!("{}… (truncated by OneUptime)", "a".repeat(max - 1))
        );
        let long_fields = stamp(&format!(
            "2026-10-30 10:00:00.123 1234 INFO {} [req-{} c d] message",
            "a".repeat(150),
            "b".repeat(500)
        ));
        for value in long_fields.attributes.values() {
            assert!(value.chars().count() <= 255, "{value}");
        }
    }

    #[test]
    fn whose_logs_these_are_and_what_a_uuid_is() {
        let record = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        };
        assert!(is_openstack_log_record(&record(&[(
            "resource.openstack.cloud.name",
            "production"
        )])));
        assert!(!is_openstack_log_record(&record(&[])));
        assert!(!is_openstack_log_record(&record(&[(
            "resource.openstack.cloud.name",
            ""
        )])));
        assert!(!is_openstack_log_record(&record(&[(
            "resource.service.name",
            "api"
        )])));
        // What a record says of itself does not make it a cloud's.
        assert!(!is_openstack_log_record(&record(&[
            ("openstack.cloud.name", "production"),
            ("openstack.service", "nova-compute"),
        ])));
        for value in [
            INSTANCE,
            "00000000-0000-0000-0000-000000000000",
            "ABCDEF12-3456-7890-ABCD-EF1234567890",
        ] {
            assert!(is_openstack_uuid(value), "{value}");
        }
        for value in [
            "",
            "x",
            "1cd8b1e641ab4e40a4c6b8b1a7d1f9f0",
            "1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9fz",
            "1cd8b1e6041ab04e40-a4c6-b8b1a7d1f9f0",
        ] {
            assert!(!is_openstack_uuid(value), "{value}");
        }
    }

    /// Whatever arrives, a stamp is made and nothing panics (Node's generated lines).
    #[test]
    fn whatever_arrives_a_stamp_is_made_and_nothing_panics() {
        let instance = format!("[instance: {INSTANCE}] ");
        let request = format!("{REQUEST} ");
        let alphabet = [
            "2026-10-30 10:00:00.123 ",
            "1234 ",
            "ERROR ",
            "nova.compute.manager ",
            "[",
            "]",
            "[-] ",
            instance.as_str(),
            "[instance: ",
            request.as_str(),
            "None ",
            "{",
            "}",
            "\"event_type\"",
            "\"payload\"",
            ":",
            ",",
            "\"",
            "\\",
            "\n",
            "\u{1b}[01;31m",
            "password=",
            "token",
            "gAAAAA",
            "://user:",
            "@",
            "oslo.messaging.notification.",
            "İ",
            "\u{1f600}",
            "null",
            "[]",
        ];
        // A fixed sequence, as Node's seeded generator gives one.
        let mut seed: u64 = 5737;
        for _ in 0..4000 {
            let mut text = String::new();
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let pieces = 1 + (seed >> 33) % 12;
            for _ in 0..pieces {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let at = usize::try_from((seed >> 33) % alphabet.len() as u64).unwrap_or(0);
                text.push_str(alphabet[at]);
            }
            let read = stamp(&text);
            assert!(read.attributes.contains_key(attribute::FORMAT), "{text:?}");
        }
    }
}
