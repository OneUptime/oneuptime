//! What a person adds to a request beside their own words, and what the AI is given of it
//! (Node's `CodeTaskContextInputUtil.readList` and `CodeTaskContextBuilder.build`).
//!
//! Notes, links and paths are kept as written. An incident, an alert, an exception or a monitor
//! is read now, under the person's own permissions - one of another project, or one their
//! labels keep from them, is refused as missing - and kept as a snapshot, redacted the way the
//! AI toolbox redacts what it hands a model and capped.
//!
//! An exception's stack trace is as it was reported - a minified one as the source maps
//! uploaded for its release name its lines, with the source around them
//! ([`crate::stack_frame_enricher`]).
//!
//! A trace and a log search are read the same way ([`super::telemetry`]): as the person's own
//! Traces and Logs pages show them.
//!
//! A profile is one function of a service's profile, read the way the Profiler reads it under
//! the person's own permissions ([`crate::code_fix::profile_evidence`]): its share of the time,
//! its hottest line, who calls it and what it calls - and how that changed since a window it is
//! compared with. On a server that reads no telemetry a trace, a log search and a profile are
//! refused, saying so ([`context_not_served_message`]).

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_telemetry::source_maps::max_bytes_per_resolve;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::access::{select_of, table, text_at, uuid_at};
use super::brief::{sanitize_exception_message, sanitize_stack_trace};
use super::present::{is_js_space, js_trim, utf16_len, utf16_prefix};
use super::telemetry::{self, TelemetryReads};
use crate::code_fix::profile_evidence::{read_function, ProfileFunctionAsk, ProfileWindow};
use crate::daily_limits::to_iso_string;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::stack_frame_enricher::{
    enrich, format_source_snippets, EnrichInput, EnrichedStackTrace,
};

/// The context types, as the Dashboard names them (`CodeTaskContextType`).
const CONTEXT_TYPES: [&str; 10] = [
    "Note",
    "Link",
    "File",
    "Incident",
    "Alert",
    "Exception",
    "Monitor",
    "Trace",
    "Logs",
    "Profile",
];

/// `CODE_TASK_LIMITS`.
const MAX_CONTEXT_ITEMS: usize = 10;
pub(crate) const MAX_NOTE_LENGTH: usize = 4000;
const MAX_LINK_LENGTH: usize = 2000;
const MAX_LINK_TITLE_LENGTH: usize = 200;
const MAX_PATH_LENGTH: usize = 500;
const MAX_SNAPSHOT_LENGTH: usize = 8000;
const MAX_LOG_SEARCH_LENGTH: usize = 200;

/// How far back a log search may look (`CODE_TASK_LOG_WINDOWS_IN_HOURS`), and does when nobody
/// says (`DEFAULT_CODE_TASK_LOG_WINDOW_IN_HOURS`).
const LOG_WINDOWS_IN_HOURS: [i64; 3] = [1, 24, 168];
const DEFAULT_LOG_WINDOW_IN_HOURS: i64 = 24;

/// How long a label is (`NOTE_LABEL_LENGTH`, `RECORD_LABEL_LENGTH`).
const NOTE_LABEL_LENGTH: usize = 60;
pub(crate) const RECORD_LABEL_LENGTH: usize = 90;

/// `CODE_TASK_LIMITS.maxFunctionNameLength`, `maxProfileTypeLength` and
/// `maxProfileWindowInDays`.
const MAX_FUNCTION_NAME_LENGTH: usize = 1000;
const MAX_PROFILE_TYPE_LENGTH: usize = 64;
const MAX_PROFILE_WINDOW_DAYS: i64 = 7;

/// How far back a profile looks when nobody says (`DEFAULT_CODE_TASK_PROFILE_WINDOW_IN_HOURS`).
const DEFAULT_PROFILE_WINDOW_IN_HOURS: i64 = 1;

/// How much of an exception's stack trace is kept (`STACK_TRACE_LINES`).
const STACK_TRACE_LINES: usize = 60;

/// What a request is told when it adds a kind of context this server does not read yet.
pub fn context_not_served_message(kind: &str) -> String {
    let what = match kind {
        "Trace" => "a trace",
        "Logs" => "a log search",
        _ => "a profile",
    };
    format!("This OneUptime server cannot add {what} to a request yet: it does not read it the way OneUptime AI is given it. Add what matters as a note instead.")
}

/// One piece of context as the Dashboard sends it (`CodeTaskContextInput`), read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContextInput {
    Note {
        text: String,
    },
    Link {
        url: String,
        title: Option<String>,
    },
    File {
        path: String,
    },
    Record {
        kind: &'static str,
        id: Uuid,
    },
    Trace {
        trace_id: String,
    },
    Logs {
        search: String,
        hours: i64,
        service_id: Option<Uuid>,
    },
    Profile(ProfileInput),
}

/// A function of a service's profile, as a request names it (`readProfile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileInput {
    pub(crate) service_id: Uuid,
    pub(crate) function_name: String,
    /// Its file, when the request names one.
    pub(crate) file_name: Option<String>,
    pub(crate) profile_type: Option<String>,
    /// Its window, or how many hours back it looks.
    pub(crate) window: ProfileWindowInput,
    /// The window it is compared with.
    pub(crate) before: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

/// A profile's window: two times, or the last hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileWindowInput {
    Between(DateTime<Utc>, DateTime<Utc>),
    LastHours(i64),
}

impl ContextInput {
    /// What makes two pieces of context the same one (`getKey`).
    fn key(&self) -> String {
        match self {
            Self::Note { text } => format!("Note||||||{text}"),
            Self::Link { url, .. } => format!("Link||||{url}"),
            Self::File { path } => format!("File|||{path}"),
            Self::Record { kind, id } => format!("{kind}|{id}"),
            Self::Trace { trace_id } => format!("Trace||||{trace_id}"),
            Self::Logs {
                search,
                hours,
                service_id,
            } => format!(
                "Logs||||||{search}|{}|{hours}",
                service_id.map(|id| id.to_string()).unwrap_or_default()
            ),
            Self::Profile(profile) => {
                let (hours, start, end) = match profile.window {
                    ProfileWindowInput::LastHours(hours) => {
                        (hours.to_string(), String::new(), String::new())
                    }
                    ProfileWindowInput::Between(start, end) => {
                        (String::new(), to_iso_string(start), to_iso_string(end))
                    }
                };
                format!(
                    "Profile|||||||{}|{hours}|{}|{}|{}|{start}|{end}",
                    profile.service_id,
                    profile.function_name,
                    profile.file_name.as_deref().unwrap_or_default(),
                    profile.profile_type.as_deref().unwrap_or_default()
                )
            }
        }
    }
}

/// `CodeTaskContextInputUtil.readList`: the context a person added to a request, refusing
/// anything that is not one of its shapes with a sentence that says what is wrong.
/// Duplicates are kept once.
pub(crate) fn read_list(raw: Option<&Value>) -> Result<Vec<ContextInput>, DbError> {
    let list = match raw {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(bad("Context must be a list.")),
    };
    if list.len() > MAX_CONTEXT_ITEMS {
        return Err(bad(format!(
            "A request can carry at most {MAX_CONTEXT_ITEMS} pieces of context."
        )));
    }
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for entry in list {
        let item = read_item(entry)?;
        if seen.insert(item.key()) {
            items.push(item);
        }
    }
    Ok(items)
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `readItem`.
fn read_item(raw: &Value) -> Result<ContextInput, DbError> {
    let Some(entry) = raw.as_object() else {
        return Err(bad("Each piece of context must be an object."));
    };
    let Some(kind) = entry
        .get("type")
        .and_then(Value::as_str)
        .and_then(|kind| CONTEXT_TYPES.iter().find(|known| **known == kind))
    else {
        return Err(bad(format!(
            "Unknown context type. Use one of: {}.",
            CONTEXT_TYPES.join(", ")
        )));
    };
    match *kind {
        "Note" => Ok(ContextInput::Note {
            text: read_text(entry.get("text"), "A note", MAX_NOTE_LENGTH)?,
        }),
        "Link" => read_link(entry),
        "File" => Ok(ContextInput::File {
            path: normalize_path(entry.get("path"))?,
        }),
        "Incident" | "Alert" | "Exception" | "Monitor" => Ok(ContextInput::Record {
            kind,
            id: read_record_id(entry.get("id"), kind)?,
        }),
        "Trace" => Ok(ContextInput::Trace {
            trace_id: read_trace_id(entry.get("traceId"))?,
        }),
        "Logs" => read_logs(entry),
        "Profile" => read_profile(entry),
        other => Err(bad(context_not_served_message(other))),
    }
}

/// `readProfile`: the service, the function, its file and kind, and its window (or how far
/// back it looks), and the window it is compared with.
fn read_profile(entry: &Map<String, Value>) -> Result<ContextInput, DbError> {
    let service_id = read_record_id(entry.get("serviceId"), "service")?;
    let function_name = read_text(
        entry.get("functionName"),
        "A function name",
        MAX_FUNCTION_NAME_LENGTH,
    )?;
    let file_name = match entry.get("fileName").and_then(Value::as_str).map(js_trim) {
        Some(file) if !file.is_empty() => {
            if utf16_len(file) > MAX_PATH_LENGTH {
                return Err(bad(format!(
                    "A file name can be at most {MAX_PATH_LENGTH} characters long."
                )));
            }
            Some(file.to_string())
        }
        _ => None,
    };
    let profile_type = match entry
        .get("profileType")
        .and_then(Value::as_str)
        .map(js_trim)
    {
        Some(kind) if !kind.is_empty() => {
            if utf16_len(kind) > MAX_PROFILE_TYPE_LENGTH {
                return Err(bad("That kind of profile is not one we know."));
            }
            Some(kind.to_string())
        }
        _ => None,
    };
    let window = if entry.contains_key("startTime") || entry.contains_key("endTime") {
        let (start, end) = read_window(entry.get("startTime"), entry.get("endTime"))?;
        ProfileWindowInput::Between(start, end)
    } else {
        let hours = match entry.get("hours").filter(|hours| !hours.is_null()) {
            None => DEFAULT_PROFILE_WINDOW_IN_HOURS,
            Some(hours) => {
                let hours = hours
                    .as_f64()
                    .or_else(|| hours.as_str()?.trim().parse().ok());
                LOG_WINDOWS_IN_HOURS
                    .into_iter()
                    .find(|window| hours == Some(*window as f64))
                    .ok_or_else(|| bad("A profile can look back the last hour, day or week."))?
            }
        };
        ProfileWindowInput::LastHours(hours)
    };
    let before = if entry.contains_key("beforeStartTime") || entry.contains_key("beforeEndTime") {
        Some(read_window(
            entry.get("beforeStartTime"),
            entry.get("beforeEndTime"),
        )?)
    } else {
        None
    };
    Ok(ContextInput::Profile(ProfileInput {
        service_id,
        function_name,
        file_name,
        profile_type,
        window,
        before,
    }))
}

/// `readWindow`: two ISO times, in order, at most a week apart.
fn read_window(
    raw_start: Option<&Value>,
    raw_end: Option<&Value>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), DbError> {
    let time = |raw: Option<&Value>| {
        raw.and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|time| time.with_timezone(&Utc))
    };
    let (Some(start), Some(end)) = (time(raw_start), time(raw_end)) else {
        return Err(bad(
            "A profile's time range needs a start and an end, as ISO timestamps.",
        ));
    };
    if start >= end {
        return Err(bad("A profile's time range must start before it ends."));
    }
    if end - start > chrono::Duration::days(MAX_PROFILE_WINDOW_DAYS) {
        return Err(bad(format!(
            "A profile's time range can be at most {MAX_PROFILE_WINDOW_DAYS} days long."
        )));
    }
    Ok((start, end))
}

/// `readText`: trimmed, not empty, and at most `max` characters.
fn read_text(raw: Option<&Value>, what: &str, max: usize) -> Result<String, DbError> {
    let text = raw
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| bad(format!("{what} cannot be empty.")))?;
    if utf16_len(text) > max {
        return Err(bad(format!("{what} can be at most {max} characters long.")));
    }
    Ok(text.to_string())
}

/// `readLink`: a full web address, as the URL standard writes it, and what to call it.
fn read_link(entry: &Map<String, Value>) -> Result<ContextInput, DbError> {
    const NOT_A_LINK: &str =
        "A link must be a full web address, starting with https:// or http://.";
    let text = read_text(entry.get("url"), "A link", MAX_LINK_LENGTH)?;
    let parsed = url::Url::parse(&text).map_err(|_| bad(NOT_A_LINK))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(bad(NOT_A_LINK));
    }
    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|title| !title.is_empty())
        .map(|title| utf16_prefix(title, MAX_LINK_TITLE_LENGTH).to_string());
    Ok(ContextInput::Link {
        url: parsed.to_string(),
        title,
    })
}

/// `normalizePath`: a path in the repository as git writes it - forward slashes, from the
/// repository's root - that can never point outside it.
pub(crate) fn normalize_path(raw: Option<&Value>) -> Result<String, DbError> {
    const NEEDS_PATH: &str = "A file needs a path in the repository.";
    let Some(raw) = raw.and_then(Value::as_str) else {
        return Err(bad(NEEDS_PATH));
    };
    let written = js_trim(raw).replace('\\', "/");
    let mut path = written.as_str();
    while let Some(rest) = path.strip_prefix("./").or_else(|| path.strip_prefix('/')) {
        path = rest;
    }
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return Err(bad(NEEDS_PATH));
    }
    if utf16_len(path) > MAX_PATH_LENGTH {
        return Err(bad(format!(
            "A path can be at most {MAX_PATH_LENGTH} characters long."
        )));
    }
    if path
        .chars()
        .any(|character| (character as u32) < 32 || character as u32 == 127)
    {
        return Err(bad("A path cannot hold control characters."));
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments
        .iter()
        .any(|segment| *segment == ".." || *segment == ".")
    {
        return Err(bad("A path must stay inside the repository (no '..')."));
    }
    Ok(segments
        .into_iter()
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/"))
}

/// `readId`: the record to add, by its id.
fn read_record_id(raw: Option<&Value>, kind: &str) -> Result<Uuid, DbError> {
    raw.and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| text.len() == 36)
        .and_then(|text| Uuid::parse_str(text).ok())
        .ok_or_else(|| bad(format!("Pick the {} to add.", kind.to_lowercase())))
}

/// `readTraceId`: 32 (or 16) hexadecimal characters.
fn read_trace_id(raw: Option<&Value>) -> Result<String, DbError> {
    raw.and_then(Value::as_str)
        .map(|text| js_trim(text).to_lowercase())
        .filter(|id| {
            matches!(id.len(), 16 | 32) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or_else(|| {
            bad("A trace ID is 32 (or 16) hexadecimal characters, as it appears on the trace's page.")
        })
}

/// `readLogs`: what the lines contain, how far back, and the service they are from.
fn read_logs(entry: &Map<String, Value>) -> Result<ContextInput, DbError> {
    let search = read_text(entry.get("search"), "A log search", MAX_LOG_SEARCH_LENGTH)?;
    let hours = match entry.get("hours").filter(|hours| !hours.is_null()) {
        None => DEFAULT_LOG_WINDOW_IN_HOURS,
        Some(hours) => {
            // A number, or the text of one, as JavaScript's `Number` reads it.
            let hours = hours
                .as_f64()
                .or_else(|| hours.as_str()?.trim().parse().ok());
            LOG_WINDOWS_IN_HOURS
                .into_iter()
                .find(|window| hours == Some(*window as f64))
                .ok_or_else(|| bad("Logs can look back the last hour, day or week."))?
        }
    };
    let service_id = entry
        .get("serviceId")
        .filter(|id| !id.is_null() && id.as_str() != Some(""));
    Ok(ContextInput::Logs {
        search,
        hours,
        service_id: match service_id {
            Some(id) => Some(read_record_id(Some(id), "service")?),
            None => None,
        },
    })
}

/// `shorten`: one line, at most `max` characters, cut with "…".
pub(crate) fn shorten(text: &str, max: usize) -> String {
    let one_line = text
        .split(is_js_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if utf16_len(&one_line) <= max {
        return one_line;
    }
    format!(
        "{}…",
        utf16_prefix(&one_line, max - 1).trim_end_matches(is_js_space)
    )
}

/// `describeUrl`: a link's host and path, for a link given no title.
fn describe_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => {
            let host = match (parsed.host_str(), parsed.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_string(),
                _ => String::new(),
            };
            let path = if parsed.path() == "/" {
                ""
            } else {
                parsed.path()
            };
            shorten(&format!("{host}{path}"), RECORD_LABEL_LENGTH)
        }
        Err(_) => shorten(url, RECORD_LABEL_LENGTH),
    }
}

/// `recordTitle`: "Incident #42: Checkout is down", "Incident: ..." when it has no number.
fn record_title(kind: &str, handle: &str, title: &str) -> String {
    if handle.is_empty() {
        format!("{kind}: {title}")
    } else {
        format!("{kind} {handle}: {title}")
    }
}

/// `facts`: "State: Open" lines, for the facts that hold something.
fn facts(pairs: &[(&str, Option<String>)]) -> String {
    pairs
        .iter()
        .filter_map(|(name, value)| {
            value
                .as_deref()
                .filter(|value| !js_trim(value).is_empty())
                .map(|value| format!("{name}: {value}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `section`: "Description:\n...", or nothing for no text.
fn section(title: &str, body: Option<String>) -> String {
    match body.as_deref().map(js_trim) {
        Some(body) if !body.is_empty() => format!("{title}:\n{body}"),
        _ => String::new(),
    }
}

/// `capSnapshot`.
pub(crate) fn cap_snapshot(text: &str) -> String {
    if utf16_len(text) <= MAX_SNAPSHOT_LENGTH {
        return text.to_string();
    }
    format!("{}\n… [truncated]", utf16_prefix(text, MAX_SNAPSHOT_LENGTH))
}

/// `renderSnapshot`: what the AI reads of a record - redacted, embedded files left out, capped.
fn render_snapshot(parts: &[String]) -> String {
    let text = parts
        .iter()
        .filter(|part| !js_trim(part).is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n\n");
    cap_snapshot(
        &ToolResultSerializer::redact_and_omit_embedded_data(&text, RedactionOptions::default())
            .text,
    )
}

/// The text a row holds in `key`.
fn text_of(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The name of the record a row's relation `key` reads.
fn name_of(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(|relation| relation.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// `numberHandle`: "#42", or the project's own numbering ("INC-42") when it has one.
fn number_handle(row: &PgRow, with_prefix: &str, plain: &str) -> String {
    if let Some(handle) = text_of(row, with_prefix) {
        return handle;
    }
    match row.get(plain) {
        Some(Value::Number(number)) => format!("#{number}"),
        Some(Value::String(text)) if !text.is_empty() => format!("#{text}"),
        _ => String::new(),
    }
}

/// `date`: when, as JavaScript's `toISOString` writes it.
fn date_of(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| to_iso_string(at.with_timezone(&Utc)))
}

/// What builds the context: the request's project and the person who asked.
pub(crate) struct ContextBuilder<'a> {
    pub(crate) db: &'a PgService,
    pub(crate) props: &'a InteractionProps,
    pub(crate) project_id: Uuid,
    /// What reads the traces, logs and profiles the person may read: none on a server without
    /// them.
    pub(crate) telemetry: Option<&'a dyn TelemetryReads>,
    /// Where the source maps an exception's frames resolve through are kept.
    pub(crate) source_maps: Option<&'a PgPool>,
}

impl ContextBuilder<'_> {
    /// `CodeTaskContextBuilder.build`: each piece as the run keeps it (`CodeTaskContextItem`).
    pub(crate) async fn build(&self, inputs: &[ContextInput]) -> Result<Vec<Value>, DbError> {
        let mut items = Vec::with_capacity(inputs.len());
        for input in inputs {
            items.push(self.build_item(input).await?);
        }
        Ok(items)
    }

    async fn build_item(&self, input: &ContextInput) -> Result<Value, DbError> {
        Ok(match input {
            ContextInput::Note { text } => json!({
                "type": "Note",
                "label": shorten(text, NOTE_LABEL_LENGTH),
                "text": text,
            }),
            ContextInput::Link { url, title } => json!({
                "type": "Link",
                "label": title.clone().unwrap_or_else(|| describe_url(url)),
                "url": url,
            }),
            ContextInput::File { path } => json!({
                "type": "File",
                "label": path,
                "path": path,
            }),
            ContextInput::Record { kind, id } => match *kind {
                "Incident" => self.incident(*id).await?,
                "Alert" => self.alert(*id).await?,
                "Exception" => self.exception(*id).await?,
                _ => self.monitor(*id).await?,
            },
            ContextInput::Trace { trace_id } => {
                telemetry::trace_item(
                    self.telemetry("Trace")?,
                    self.props,
                    self.project_id,
                    trace_id,
                )
                .await?
            }
            ContextInput::Logs {
                search,
                hours,
                service_id,
            } => {
                telemetry::logs_item(
                    self.telemetry("Logs")?,
                    self.props,
                    self.project_id,
                    (search, *hours, *service_id),
                )
                .await?
            }
            ContextInput::Profile(profile) => self.profile(profile).await?,
        })
    }

    /// `buildProfile`: one function of a service's profile, read as the person may read it.
    async fn profile(&self, profile: &ProfileInput) -> Result<Value, DbError> {
        let telemetry = self.telemetry("Profile")?;
        let (start, end) = match profile.window {
            ProfileWindowInput::Between(start, end) => (start, end),
            ProfileWindowInput::LastHours(hours) => {
                let end = Utc::now();
                (end - chrono::Duration::hours(hours), end)
            }
        };
        let ask = ProfileFunctionAsk {
            service_id: profile.service_id,
            function_name: &profile.function_name,
            file_name: profile.file_name.as_deref(),
            profile_type: profile.profile_type.as_deref(),
            window: ProfileWindow { start, end },
            before_window: profile
                .before
                .map(|(start, end)| ProfileWindow { start, end }),
        };
        let evidence = read_function(telemetry, self.props, self.project_id, &ask)
            .await
            .map_err(|error| {
                telemetry::not_read(
                    error,
                    "That profile could not be read. You may not have access to profiles.",
                )
            })?;
        let Some(evidence) = evidence else {
            return Err(bad("That function took no time in this service's profiles in that time range. Pick a function shown in Profiles, or a longer time range."));
        };
        // The service's name for the label, when the person may read the service.
        let service = self
            .read(
                "Service",
                profile.service_id,
                select_of(&["_id", "name"]),
                "",
            )
            .await
            .ok()
            .and_then(|row| text_at(&row, "name"))
            .filter(|name| !name.is_empty());
        let label = match &service {
            Some(service) => format!("Profile: {} in {service}", profile.function_name),
            None => format!("Profile: {}", profile.function_name),
        };
        let lead = match &service {
            Some(service) => {
                format!("The continuous profile of {service}, for the function below:")
            }
            None => "The continuous profile, for the function below:".to_string(),
        };
        // As `get_profile_function` writes it: the evidence, and why its kind is read when CPU
        // time was the default and the window had none.
        let mut written = evidence.to_text();
        let note = evidence.kind.note();
        if !note.is_empty() {
            written.push_str(&format!("\nNote:{note}"));
        }
        let text = ToolResultSerializer::redact_and_omit_embedded_data(
            &written,
            RedactionOptions::default(),
        )
        .text;
        let mut item = Map::from_iter([
            ("type".to_string(), json!("Profile")),
            (
                "label".to_string(),
                json!(shorten(&label, RECORD_LABEL_LENGTH)),
            ),
            ("functionName".to_string(), json!(profile.function_name)),
            ("startTime".to_string(), json!(to_iso_string(start))),
            ("endTime".to_string(), json!(to_iso_string(end))),
            (
                "snapshot".to_string(),
                json!(cap_snapshot(&format!("{lead}\n{text}"))),
            ),
            (
                "serviceId".to_string(),
                json!(profile.service_id.to_string()),
            ),
        ]);
        if let Some(file) = &profile.file_name {
            item.insert("fileName".to_string(), json!(file));
        }
        if let Some(kind) = &profile.profile_type {
            item.insert("profileType".to_string(), json!(kind));
        }
        if let Some((start, end)) = profile.before {
            item.insert("beforeStartTime".to_string(), json!(to_iso_string(start)));
            item.insert("beforeEndTime".to_string(), json!(to_iso_string(end)));
        }
        Ok(Value::Object(item))
    }

    /// What reads telemetry for a piece of `kind`, or why none is added here.
    fn telemetry(&self, kind: &str) -> Result<&dyn TelemetryReads, DbError> {
        self.telemetry
            .ok_or_else(|| bad(context_not_served_message(kind)))
    }

    /// The record `id` of `table_name`, read as the person may read it.
    async fn read(
        &self,
        table_name: &str,
        id: Uuid,
        select: Map<String, Value>,
        missing: &str,
    ) -> Result<PgRow, DbError> {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        let found = self
            .db
            .find_by(
                table(table_name)?,
                query,
                Some(&select),
                None,
                0,
                1,
                self.props,
                false,
            )
            .await;
        match found {
            Ok(found) => found.rows.into_iter().next().ok_or_else(|| bad(missing)),
            // A record the person may not read is missing to them.
            Err(DbError::NotAuthorized(_) | DbError::NotFound(_) | DbError::Forbidden(_)) => {
                Err(bad(missing))
            }
            Err(error) => Err(error),
        }
    }

    /// `buildIncident`.
    async fn incident(&self, id: Uuid) -> Result<Value, DbError> {
        let mut select = select_of(&[
            "_id",
            "title",
            "description",
            "rootCause",
            "incidentNumber",
            "incidentNumberWithPrefix",
            "createdAt",
        ]);
        select.insert("currentIncidentState".to_string(), json!({ "name": true }));
        select.insert("incidentSeverity".to_string(), json!({ "name": true }));
        select.insert("monitors".to_string(), json!({ "name": true }));
        let row = self
            .read(
                "Incident",
                id,
                select,
                "That incident was not found in this project, or you cannot see it.",
            )
            .await?;
        let handle = number_handle(&row, "incidentNumberWithPrefix", "incidentNumber");
        let title = record_title(
            "Incident",
            &handle,
            &text_of(&row, "title").unwrap_or_default(),
        );
        let monitors = row
            .get("monitors")
            .and_then(Value::as_array)
            .map(|monitors| {
                monitors
                    .iter()
                    .filter_map(|monitor| monitor.get("name").and_then(Value::as_str))
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        Ok(json!({
            "type": "Incident",
            "recordId": id.to_string(),
            "label": shorten(&title, RECORD_LABEL_LENGTH),
            "snapshot": render_snapshot(&[
                title.clone(),
                facts(&[
                    ("State", name_of(&row, "currentIncidentState")),
                    ("Severity", name_of(&row, "incidentSeverity")),
                    ("Declared", date_of(&row, "createdAt")),
                    ("Monitors", monitors),
                ]),
                section("Description", text_of(&row, "description")),
                section("Root cause", text_of(&row, "rootCause")),
            ]),
        }))
    }

    /// `buildAlert`.
    async fn alert(&self, id: Uuid) -> Result<Value, DbError> {
        let mut select = select_of(&[
            "_id",
            "title",
            "description",
            "rootCause",
            "alertNumber",
            "alertNumberWithPrefix",
            "createdAt",
        ]);
        select.insert("currentAlertState".to_string(), json!({ "name": true }));
        select.insert("alertSeverity".to_string(), json!({ "name": true }));
        select.insert("monitor".to_string(), json!({ "name": true }));
        let row = self
            .read(
                "Alert",
                id,
                select,
                "That alert was not found in this project, or you cannot see it.",
            )
            .await?;
        let handle = number_handle(&row, "alertNumberWithPrefix", "alertNumber");
        let title = record_title(
            "Alert",
            &handle,
            &text_of(&row, "title").unwrap_or_default(),
        );
        Ok(json!({
            "type": "Alert",
            "recordId": id.to_string(),
            "label": shorten(&title, RECORD_LABEL_LENGTH),
            "snapshot": render_snapshot(&[
                title.clone(),
                facts(&[
                    ("State", name_of(&row, "currentAlertState")),
                    ("Severity", name_of(&row, "alertSeverity")),
                    ("Created", date_of(&row, "createdAt")),
                    ("Monitor", name_of(&row, "monitor")),
                ]),
                section("Description", text_of(&row, "description")),
                section("Root cause", text_of(&row, "rootCause")),
            ]),
        }))
    }

    /// `buildException`: its type and message with their values scrubbed, where and how often it
    /// happened, and the top of its stack trace.
    async fn exception(&self, id: Uuid) -> Result<Value, DbError> {
        let row = self
            .read(
                "TelemetryException",
                id,
                select_of(&[
                    "_id",
                    "message",
                    "exceptionType",
                    "stackTrace",
                    "occuranceCount",
                    "firstSeenAt",
                    "lastSeenAt",
                    "environment",
                    "isResolved",
                    "primaryEntityId",
                    "firstSeenInRelease",
                    "lastSeenInRelease",
                ]),
                "That exception was not found in this project, or you cannot see it.",
            )
            .await?;
        // The service's name, when the person may see the service.
        let service = match uuid_at(&row, "primaryEntityId") {
            Some(service_id) => self
                .read("Service", service_id, select_of(&["_id", "name"]), "")
                .await
                .ok()
                .and_then(|service| text_of(&service, "name")),
            None => None,
        };
        let message = sanitize_exception_message(&text_of(&row, "message").unwrap_or_default());
        let exception_type =
            text_of(&row, "exceptionType").unwrap_or_else(|| "Exception".to_string());
        let label = if message.is_empty() {
            exception_type.clone()
        } else {
            format!("{exception_type}: {message}")
        };
        // A minified trace, as the source maps uploaded for its release name its lines.
        let raw_stack_trace = text_of(&row, "stackTrace").unwrap_or_default();
        let service_id = text_of(&row, "primaryEntityId");
        let (last_release, first_release) = (
            text_of(&row, "lastSeenInRelease"),
            text_of(&row, "firstSeenInRelease"),
        );
        let enriched = if service_id.is_some()
            && !raw_stack_trace.is_empty()
            && (last_release.is_some() || first_release.is_some())
        {
            Some(
                enrich(
                    self.source_maps,
                    EnrichInput {
                        project_id: self.project_id,
                        service_id: service_id.as_deref(),
                        service_version: last_release.as_deref(),
                        fallback_service_version: first_release.as_deref(),
                        stack_trace: &raw_stack_trace,
                        include_snippets: true,
                    },
                    max_bytes_per_resolve(),
                )
                .await,
            )
        } else {
            None
        }
        .filter(EnrichedStackTrace::is_resolved);
        let stack_trace =
            sanitize_stack_trace(enriched.as_ref().map_or(raw_stack_trace.as_str(), |told| {
                told.enriched_stack_trace.as_str()
            }))
            .split('\n')
            .take(STACK_TRACE_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        let source_snippets = enriched
            .as_ref()
            .map(|told| format_source_snippets(&told.frames, 3))
            .filter(|snippets| !snippets.is_empty());
        let occurrences = match row.get("occuranceCount") {
            Some(Value::Number(count)) => Some(count.to_string()),
            Some(Value::String(count)) => Some(count.clone()),
            _ => None,
        };
        let is_resolved = row.get("isResolved") == Some(&Value::Bool(true));
        Ok(json!({
            "type": "Exception",
            "recordId": id.to_string(),
            "label": shorten(&label, RECORD_LABEL_LENGTH),
            "snapshot": render_snapshot(&[
                format!("{exception_type}: {message}"),
                facts(&[
                    ("Service", service),
                    ("Environment", text_of(&row, "environment")),
                    ("Occurrences", occurrences),
                    ("First seen", date_of(&row, "firstSeenAt")),
                    ("Last seen", date_of(&row, "lastSeenAt")),
                    ("Resolved", is_resolved.then(|| "yes".to_string())),
                ]),
                section("Stack trace", Some(stack_trace)),
                section("Source code context (from source maps)", source_snippets),
            ]),
        }))
    }

    /// `buildMonitor`.
    async fn monitor(&self, id: Uuid) -> Result<Value, DbError> {
        let mut select = select_of(&["_id", "name", "description", "monitorType"]);
        select.insert("currentMonitorStatus".to_string(), json!({ "name": true }));
        let row = self
            .read(
                "Monitor",
                id,
                select,
                "That monitor was not found in this project, or you cannot see it.",
            )
            .await?;
        let name = text_of(&row, "name");
        Ok(json!({
            "type": "Monitor",
            "recordId": id.to_string(),
            "label": shorten(name.as_deref().unwrap_or("Monitor"), RECORD_LABEL_LENGTH),
            "snapshot": render_snapshot(&[
                format!("Monitor: {}", name.as_deref().unwrap_or_default()),
                facts(&[
                    ("Type", text_of(&row, "monitorType")),
                    ("Status", name_of(&row, "currentMonitorStatus")),
                ]),
                section("Description", text_of(&row, "description")),
            ]),
        }))
    }
}

/// The incidents and alerts a turn's request carries (`CarriedRecords.ofTaskContext`): every
/// one its context names, each once, as the lists keep them (lower case).
pub(crate) fn carried_records(context: &[Value]) -> (Vec<String>, Vec<String>) {
    let mut incidents: Vec<String> = Vec::new();
    let mut alerts: Vec<String> = Vec::new();
    for item in context {
        let Some(id) = item
            .get("recordId")
            .and_then(Value::as_str)
            .map(|id| js_trim(id).to_lowercase())
            .filter(|id| id.len() == 36 && Uuid::parse_str(id).is_ok())
        else {
            continue;
        };
        let list = match item.get("type").and_then(Value::as_str) {
            Some("Incident") => &mut incidents,
            Some("Alert") => &mut alerts,
            _ => continue,
        };
        if !list.contains(&id) {
            list.push(id);
        }
    }
    (incidents, alerts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn context_is_read_as_node_reads_it() -> Result<(), DbError> {
        let items = read_list(Some(&json!([
            { "type": "Note", "text": "  the stack  " },
            { "type": "Note", "text": "the stack" },
            { "type": "Link", "url": "https://example.com/docs/a b", "title": "  Docs " },
            { "type": "File", "path": "./src\\login.ts/" },
            { "type": "Incident", "id": "C0DE0000-0000-4000-8000-000000000001" },
        ])))?;
        assert_eq!(
            items,
            vec![
                ContextInput::Note {
                    text: "the stack".to_string()
                },
                ContextInput::Link {
                    url: "https://example.com/docs/a%20b".to_string(),
                    title: Some("Docs".to_string()),
                },
                ContextInput::File {
                    path: "src/login.ts".to_string()
                },
                ContextInput::Record {
                    kind: "Incident",
                    id: Uuid::parse_str("c0de0000-0000-4000-8000-000000000001")
                        .map_err(|e| DbError::BadData(e.to_string()))?,
                },
            ]
        );
        assert_eq!(read_list(None)?, Vec::new());
        Ok(())
    }

    /// A path is read in a time that follows its length, whatever it begins with.
    #[test]
    fn a_path_that_begins_with_very_many_slashes_is_read_as_fast_as_any_other() {
        for start in ["/", "./", "\\"] {
            let path = format!("{}src/login.ts", start.repeat(1_000_000));
            let list = json!([{ "type": "File", "path": path }]);
            let asked = Instant::now();
            let read = read_list(Some(&list));
            let took = asked.elapsed();
            let path = "src/login.ts".to_string();
            assert_eq!(read.ok(), Some(vec![ContextInput::File { path }]));
            assert!(took < Duration::from_secs(3), "{start}: {took:?}");
        }
    }

    #[test]
    fn context_that_is_not_one_of_its_shapes_is_refused_in_node_words() {
        let refusal = |raw: Value| match read_list(Some(&raw)) {
            Err(DbError::BadData(message)) => message,
            other => format!("{other:?}"),
        };
        assert_eq!(refusal(json!("x")), "Context must be a list.");
        assert_eq!(
            refusal(json!([{ "type": "Note", "text": " " }])),
            "A note cannot be empty."
        );
        assert_eq!(
            refusal(json!([{ "type": "Link", "url": "ftp://example.com" }])),
            "A link must be a full web address, starting with https:// or http://."
        );
        assert_eq!(
            refusal(json!([{ "type": "File", "path": "src/../../etc" }])),
            "A path must stay inside the repository (no '..')."
        );
        assert_eq!(
            refusal(json!([{ "type": "Alert", "id": "nope" }])),
            "Pick the alert to add."
        );
        assert_eq!(
            refusal(json!([{ "type": "Robot" }])),
            "Unknown context type. Use one of: Note, Link, File, Incident, Alert, Exception, Monitor, Trace, Logs, Profile."
        );
        assert_eq!(
            refusal(json!([{ "type": "Trace", "traceId": "abc" }])),
            "A trace ID is 32 (or 16) hexadecimal characters, as it appears on the trace's page."
        );
        let service = "c0de1000-0000-4000-8000-0000000000e9";
        assert_eq!(
            refusal(json!([{ "type": "Profile", "serviceId": "x", "functionName": "f" }])),
            "Pick the service to add."
        );
        assert_eq!(
            refusal(json!([{ "type": "Profile", "serviceId": service, "functionName": " " }])),
            "A function name cannot be empty."
        );
        assert_eq!(
            refusal(
                json!([{ "type": "Profile", "serviceId": service, "functionName": "f", "hours": 3 }])
            ),
            "A profile can look back the last hour, day or week."
        );
        assert_eq!(
            refusal(json!([{
                "type": "Profile", "serviceId": service, "functionName": "f",
                "startTime": "2026-12-10T10:00:00.000Z", "endTime": "2026-12-10T09:00:00.000Z",
            }])),
            "A profile's time range must start before it ends."
        );
        assert_eq!(
            refusal(json!([{
                "type": "Profile", "serviceId": service, "functionName": "f",
                "startTime": "2026-12-01T00:00:00.000Z", "endTime": "2026-12-10T00:00:00.000Z",
            }])),
            "A profile's time range can be at most 7 days long."
        );
        let eleven: Vec<Value> = (0..11)
            .map(|n| json!({ "type": "Note", "text": format!("note {n}") }))
            .collect();
        assert_eq!(
            refusal(Value::Array(eleven)),
            "A request can carry at most 10 pieces of context."
        );
    }

    #[test]
    fn a_profile_is_read_with_its_window_or_the_last_hour() -> Result<(), DbError> {
        let service = Uuid::from_u128(9);
        let items = read_list(Some(&json!([
            { "type": "Profile", "serviceId": service.to_string(), "functionName": "parse", "fileName": " src/parse.ts " },
            { "type": "Profile", "serviceId": service.to_string(), "functionName": "parse", "fileName": "src/parse.ts" },
            {
                "type": "Profile", "serviceId": service.to_string(), "functionName": "parse",
                "profileType": "memory", "startTime": "2026-12-10T09:00:00.000Z", "endTime": "2026-12-10T10:00:00.000Z",
                "beforeStartTime": "2026-12-09T09:00:00.000Z", "beforeEndTime": "2026-12-09T10:00:00.000Z",
            },
        ])))?;
        // The same function in the last hour is one piece of context.
        assert_eq!(items.len(), 2);
        let ContextInput::Profile(first) = &items[0] else {
            return Err(DbError::BadData(format!("{:?}", items[0])));
        };
        assert_eq!(first.file_name.as_deref(), Some("src/parse.ts"));
        assert_eq!(first.window, ProfileWindowInput::LastHours(1));
        let ContextInput::Profile(second) = &items[1] else {
            return Err(DbError::BadData(format!("{:?}", items[1])));
        };
        assert_eq!(second.profile_type.as_deref(), Some("memory"));
        assert!(matches!(second.window, ProfileWindowInput::Between(..)));
        assert!(second.before.is_some());
        Ok(())
    }

    #[test]
    fn labels_are_shortened_and_links_named_by_their_address() {
        assert_eq!(shorten("a  b\n c", 60), "a b c");
        assert_eq!(shorten(&"x".repeat(70), 60), format!("{}…", "x".repeat(59)));
        assert_eq!(describe_url("https://example.com/"), "example.com");
        assert_eq!(
            describe_url("http://example.com:8080/a/b"),
            "example.com:8080/a/b"
        );
    }

    #[test]
    fn a_turn_carries_the_incidents_and_alerts_its_context_names() {
        let (incidents, alerts) = carried_records(&[
            json!({ "type": "Incident", "recordId": "C0DE0000-0000-4000-8000-000000000001" }),
            json!({ "type": "Incident", "recordId": "c0de0000-0000-4000-8000-000000000001" }),
            json!({ "type": "Alert", "recordId": "c0de0000-0000-4000-8000-000000000002" }),
            json!({ "type": "Monitor", "recordId": "c0de0000-0000-4000-8000-000000000003" }),
        ]);
        assert_eq!(incidents, vec!["c0de0000-0000-4000-8000-000000000001"]);
        assert_eq!(alerts, vec!["c0de0000-0000-4000-8000-000000000002"]);
    }
}

#[cfg(test)]
#[path = "context_coverage_tests.rs"]
mod coverage_tests;
