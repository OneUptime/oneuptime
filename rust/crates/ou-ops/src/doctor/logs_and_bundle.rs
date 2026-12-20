//! Recent logs and reference search (`DoctorLogs.js` / `Doctor.js::logsSectionOf`)
//! and support bundle archive creation (`SupportBundle.js`).

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use regex_automata::meta::Regex;
use serde_json::{Map, Value};

use super::in_container_fallback::APP_SERVICE;
use super::kubernetes::{app_answer_of, AppAnswer};
use super::services::{
    is_error_line, is_stack_frame, readable_log_line, with_fewer_frames_of, COMMAND_TIMEOUT,
};
use crate::compose::{compose, words};
use crate::http::{ask, Answer, Asked, Request};
use crate::ingress::ingress_of;
use crate::runner::{Command, Runner};
use crate::settings::{is_placeholder_value, split_line_ending, unquoted, Environment, Settings};

// ============================================================================
// 1. DoctorLogs.js
// ============================================================================

/// Default `--since` window for `--logs`.
pub const DEFAULT_SINCE: &str = "1h";
/// Default `--since` window for `--reference`.
pub const DEFAULT_REFERENCE_SINCE: &str = "24h";
/// Maximum error lines shown per service for `--logs`.
pub const ERRORS_PER_SERVICE: usize = 5;
const LINES_READ_BEFORE_REFERENCE: usize = 60;
const LINES_BEFORE_REFERENCE: usize = 10;
const LINES_AFTER_REFERENCE: usize = 2;
const REFERENCE_PLACES_SHOWN: usize = 10;
const LOG_READ_TIMEOUT: Duration = Duration::from_secs(3 * 60);

/// Parsed line from `docker compose logs --no-color --timestamps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeLogLine {
    pub container: String,
    pub service: String,
    pub time: Option<String>,
    pub text: String,
    pub count: usize,
}

fn split_docker_timestamp(rest: &str) -> Option<(String, &str)> {
    // YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM) optionally followed by space
    let bytes = rest.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    let ok_base = (0..4).all(digit)
        && bytes[4] == b'-'
        && (5..7).all(digit)
        && bytes[7] == b'-'
        && (8..10).all(digit)
        && bytes[10] == b'T'
        && (11..13).all(digit)
        && bytes[13] == b':'
        && (14..16).all(digit)
        && bytes[16] == b':'
        && (17..19).all(digit);
    if !ok_base {
        return None;
    }
    let mut pos = 19;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == frac_start {
            return None;
        }
    }
    match bytes.get(pos) {
        Some(b'Z') => pos += 1,
        Some(b'+' | b'-')
            if digit(pos + 1)
                && digit(pos + 2)
                && bytes.get(pos + 3) == Some(&b':')
                && digit(pos + 4)
                && digit(pos + 5) =>
        {
            pos += 6;
        }
        _ => return None,
    }
    let time = rest[..pos].to_string();
    let tail = if bytes.get(pos) == Some(&b' ') {
        &rest[pos + 1..]
    } else {
        &rest[pos..]
    };
    Some((time, tail))
}

fn has_own_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return false;
    }
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    (0..4).all(digit)
        && matches!(bytes[4], b'-' | b'/' | b'.')
        && (5..7).all(digit)
        && matches!(bytes[7], b'-' | b'/' | b'.')
        && (8..10).all(digit)
        && matches!(bytes[10], b'T' | b' ')
        && (11..13).all(digit)
        && bytes[13] == b':'
        && (14..16).all(digit)
        && bytes[16] == b':'
        && (17..19).all(digit)
}

/// Parses a `docker compose logs` line (`DoctorLogs.js::composeLogLineOf`).
pub fn compose_log_line_of(raw_line: &str) -> Option<ComposeLogLine> {
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let bar = line.find(" | ")?;
    if bar > 60 {
        return None;
    }
    let container = line[..bar].trim();
    if container.is_empty() {
        return None;
    }
    let rest = &line[bar + 3..];
    let (time, text) = match split_docker_timestamp(rest) {
        Some((t, after)) => (Some(t), after.trim_end().to_string()),
        None => (None, rest.trim_end().to_string()),
    };
    let service = match container.rfind('-') {
        Some(dash)
            if dash + 1 < container.len()
                && container[dash + 1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            container[..dash].to_string()
        }
        _ => container.to_string(),
    };
    Some(ComposeLogLine {
        container: container.to_string(),
        service,
        time,
        text,
        count: 0,
    })
}

/// Formats an RFC 3339 Docker timestamp as `YYYY-MM-DD HH:MM:SS UTC` (`timeWordsOf`).
pub fn time_words_of(time: &str) -> String {
    let Some((ts, tail)) = split_docker_timestamp(time) else {
        return time.to_string();
    };
    if !tail.is_empty() {
        return time.to_string();
    }
    let date = &ts[..10];
    let clock = &ts[11..19];
    let tz = if ts.ends_with('Z') {
        "UTC"
    } else if ts.len() >= 6 {
        &ts[ts.len() - 6..]
    } else {
        ""
    };
    format!("{date} {clock} {tz}")
}

/// Formats a [`ComposeLogLine`] with its timestamp unless the line starts with one (`shownLineOf`).
pub fn shown_line_of(entry: &ComposeLogLine) -> String {
    match &entry.time {
        Some(time) if !has_own_time(&entry.text) => {
            format!("{}  {}", time_words_of(time), entry.text)
        }
        _ => entry.text.clone(),
    }
}

fn is_go_duration_extended(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            let frac = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == frac {
                return false;
            }
        }
        let rest = &text[i..];
        let unit_len = if rest.starts_with("ns") || rest.starts_with("us") || rest.starts_with("ms")
        {
            2
        } else if rest.starts_with("µs") {
            "µs".len()
        } else if rest.starts_with('s') || rest.starts_with('m') || rest.starts_with('h') {
            1
        } else {
            return false;
        };
        i += unit_len;
    }
    text.bytes().any(|b| (b'1'..=b'9').contains(&b))
}

fn is_date_or_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    if bytes.len() < 10
        || !(0..4).all(digit)
        || bytes[4] != b'-'
        || !(5..7).all(digit)
        || bytes[7] != b'-'
        || !(8..10).all(digit)
    {
        return false;
    }
    if bytes.len() == 10 {
        return true;
    }
    if !matches!(bytes[10], b'T' | b' ')
        || bytes.len() < 16
        || !(11..13).all(digit)
        || bytes[13] != b':'
        || !(14..16).all(digit)
    {
        return false;
    }
    let mut pos = 16;
    if bytes.get(pos) == Some(&b':') {
        if !(digit(pos + 1) && digit(pos + 2)) {
            return false;
        }
        pos += 3;
        if bytes.get(pos) == Some(&b'.') {
            pos += 1;
            let frac = pos;
            while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
                pos += 1;
            }
            if pos == frac {
                return false;
            }
        }
    }
    if pos == bytes.len() {
        return true;
    }
    if bytes.get(pos) == Some(&b'Z') && pos + 1 == bytes.len() {
        return true;
    }
    matches!(bytes.get(pos), Some(b'+' | b'-'))
        && digit(pos + 1)
        && digit(pos + 2)
        && bytes.get(pos + 3) == Some(&b':')
        && digit(pos + 4)
        && digit(pos + 5)
        && pos + 6 == bytes.len()
}

/// Validates and normalizes `--since` (`DoctorLogs.js::sinceOf`).
pub fn since_of(value: &str) -> Option<String> {
    let text = value.trim();
    if let Some(days_str) = text.strip_suffix('d') {
        if !days_str.is_empty() && days_str.bytes().all(|b| b.is_ascii_digit()) {
            let days: u64 = days_str.parse().ok()?;
            if days > 0 {
                return Some(format!("{}h", days.saturating_mul(24)));
            }
        }
    }
    if is_go_duration_extended(text) {
        return Some(text.to_string());
    }
    if is_date_or_timestamp(text) {
        return Some(text.replacen(' ', "T", 1));
    }
    // Unix timestamp: >= 9 digits, optional fraction.
    let (int_part, frac_ok) = match text.split_once('.') {
        Some((i, f)) => (i, !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit())),
        None => (text, true),
    };
    if frac_ok && int_part.len() >= 9 && int_part.bytes().all(|b| b.is_ascii_digit()) {
        return Some(text.to_string());
    }
    None
}

/// Human-readable description of a normalized `--since` window (`windowWordsOf`).
pub fn window_words_of(since: &str) -> String {
    if let Some(unit_ch) = since
        .chars()
        .last()
        .filter(|c| matches!(c, 'h' | 'm' | 's'))
    {
        let digits = &since[..since.len() - 1];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(mut count) = digits.parse::<u64>() {
                let mut unit = match unit_ch {
                    'h' => "hour",
                    'm' => "minute",
                    _ => "second",
                };
                if unit == "hour" && count >= 48 && count % 24 == 0 {
                    count /= 24;
                    unit = "day";
                }
                return if count == 1 {
                    format!("in the last {unit}")
                } else {
                    format!("in the last {count} {unit}s")
                };
            }
        }
    }
    let starts_duration = since
        .chars()
        .find(|c| !(c.is_ascii_digit() || *c == '.'))
        .is_some_and(|c| c.is_ascii_lowercase() || c == 'µ')
        && since
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.');
    if starts_duration {
        format!("in the last {since}")
    } else {
        format!("since {since}")
    }
}

/// Validates and lowercases `--reference` (`DoctorLogs.js::referenceOf`).
pub fn reference_of(value: &str) -> Option<String> {
    let text = value.trim();
    if (4..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        Some(text.to_ascii_lowercase())
    } else {
        None
    }
}

/// A place in a service's log that mentions `--reference`.
#[derive(Debug, Clone)]
pub struct ReferencePlace {
    pub service: String,
    pub container: String,
    pub before: Vec<ComposeLogLine>,
    pub lines: Vec<ComposeLogLine>,
    after: usize,
}

/// Incremental log scanner for `--logs` and `--reference` (`DoctorLogs.js::logSearchOf`).
#[derive(Debug)]
pub struct LogSearch {
    reference: Option<String>,
    error_order: Vec<String>,
    errors: HashMap<String, VecDeque<ComposeLogLine>>,
    before: HashMap<String, VecDeque<ComposeLogLine>>,
    counts: HashMap<String, usize>,
    shown_up_to: HashMap<String, usize>,
    open: HashMap<String, usize>,
    places: Vec<ReferencePlace>,
    found: usize,
    shown: usize,
}

impl LogSearch {
    pub fn new(reference: Option<String>) -> Self {
        Self {
            reference,
            error_order: Vec::new(),
            errors: HashMap::new(),
            before: HashMap::new(),
            counts: HashMap::new(),
            shown_up_to: HashMap::new(),
            open: HashMap::new(),
            places: Vec::new(),
            found: 0,
            shown: 0,
        }
    }

    pub fn add(&mut self, raw_line: &str) {
        let Some(mut entry) = compose_log_line_of(raw_line) else {
            return;
        };
        entry.text = readable_log_line(&entry.text);

        let Some(ref reference) = self.reference else {
            if is_error_line(&entry.text) && !is_stack_frame(&entry.text) {
                let svc = entry.service.clone();
                if !self.errors.contains_key(&svc) {
                    self.error_order.push(svc.clone());
                }
                let q = self.errors.entry(svc).or_default();
                q.push_back(entry);
                if q.len() > ERRORS_PER_SERVICE {
                    q.pop_front();
                }
            }
            return;
        };

        let container = entry.container.clone();
        let count = self.counts.get(&container).copied().unwrap_or(0) + 1;
        self.counts.insert(container.clone(), count);
        entry.count = count;

        let names = raw_line.to_ascii_lowercase().contains(reference.as_str());
        if names {
            self.found += 1;
        }

        if let Some(&place_idx) = self.open.get(&container) {
            let place = &mut self.places[place_idx];
            place.lines.push(entry.clone());
            if names {
                self.shown += 1;
                place.after = LINES_AFTER_REFERENCE;
            } else if !is_stack_frame(&entry.text) {
                place.after = place.after.saturating_sub(1);
            }
            self.shown_up_to.insert(container.clone(), count);
            if place.after == 0 {
                self.open.remove(&container);
            }
        } else if names && self.places.len() < REFERENCE_PLACES_SHOWN {
            let up_to = self.shown_up_to.get(&container).copied().unwrap_or(0);
            let prior: Vec<ComposeLogLine> = self
                .before
                .get(&container)
                .map(|q| q.iter().filter(|l| l.count > up_to).cloned().collect())
                .unwrap_or_default();
            let place_idx = self.places.len();
            self.places.push(ReferencePlace {
                service: entry.service.clone(),
                container: container.clone(),
                before: prior,
                lines: vec![entry.clone()],
                after: LINES_AFTER_REFERENCE,
            });
            self.shown += 1;
            self.open.insert(container.clone(), place_idx);
            self.shown_up_to.insert(container.clone(), count);
        }

        let buf = self.before.entry(container).or_default();
        buf.push_back(entry);
        if buf.len() > LINES_READ_BEFORE_REFERENCE {
            buf.pop_front();
        }
    }

    pub fn errors(&self) -> Vec<(String, Vec<ComposeLogLine>)> {
        self.error_order
            .iter()
            .filter_map(|svc| {
                self.errors
                    .get(svc)
                    .map(|q| (svc.clone(), q.iter().cloned().collect()))
            })
            .collect()
    }

    pub fn places(&self) -> &[ReferencePlace] {
        &self.places
    }

    pub fn found(&self) -> usize {
        self.found
    }

    pub fn shown(&self) -> usize {
        self.shown
    }
}

/// Renders one reference place with folded stack frames (`referencePlaceLinesOf`).
pub fn reference_place_lines_of(place: &ReferencePlace) -> Vec<String> {
    let fmt = |entry: &ComposeLogLine| -> String {
        if is_stack_frame(&entry.text) {
            entry.text.clone()
        } else {
            shown_line_of(entry)
        }
    };
    let before_folded = with_fewer_frames_of(&place.before.iter().map(fmt).collect::<Vec<_>>());
    let start = before_folded.len().saturating_sub(LINES_BEFORE_REFERENCE);
    let mut out = before_folded[start..].to_vec();
    out.extend(with_fewer_frames_of(
        &place.lines.iter().map(fmt).collect::<Vec<_>>(),
    ));
    out
}

/// Runs `docker compose logs --no-color --timestamps --since <since>` and formats
/// the `--logs` / `--reference` output section (`Doctor.js::logsSectionOf`).
pub fn logs_section_of(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    since: &str,
    reference: Option<&str>,
) -> Vec<String> {
    let mut search = LogSearch::new(reference.map(str::to_string));
    let window = window_words_of(since);
    let result = runner.run(
        &compose(
            folder,
            env,
            &words(&["logs", "--no-color", "--timestamps", "--since", since]),
        )
        .timeout(LOG_READ_TIMEOUT),
    );
    let timed_out = result.did_time_out();
    let mut lines = vec![String::new()];

    if !timed_out && !result.succeeded() {
        let reason = result
            .stderr
            .split('\n')
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
            .or_else(|| result.error.clone())
            .unwrap_or_else(|| format!("exit code {}", result.code()));
        lines.push(format!("The services' logs could not be read ({reason})."));
        return lines;
    }

    for raw_line in result.stdout.split('\n') {
        if !raw_line.is_empty() {
            search.add(raw_line);
        }
    }

    if let Some(reference) = reference {
        let places = search.places();
        if places.is_empty() {
            lines.push(format!(
                "No service logged a line that names reference {reference} {window}."
            ));
            lines.push(format!(
                "If the error is older, say how far back to look, such as npm run doctor -- --logs --reference {reference} --since 7d."
            ));
        } else {
            lines.push(format!("Lines that name reference {reference}, {window}:"));
            for place in places {
                lines.push(format!("  {}", place.service));
                for line in reference_place_lines_of(place) {
                    lines.push(format!("    {line}"));
                }
            }
            let hidden = search.found().saturating_sub(search.shown());
            if hidden > 0 {
                lines.push(format!(
                    "{hidden} more {} it after these.",
                    if hidden == 1 {
                        "line names"
                    } else {
                        "lines name"
                    }
                ));
            }
        }
    } else {
        let errors = search.errors();
        if errors.is_empty() {
            lines.push(format!("No service logged an error {window}."));
        } else {
            lines.push(format!(
                "Errors {window}, the last {ERRORS_PER_SERVICE} of each service:"
            ));
            for (service, err_lines) in errors {
                lines.push(format!("  {service}"));
                for entry in err_lines {
                    lines.push(format!("    {}", shown_line_of(&entry)));
                }
            }
        }
    }

    if timed_out {
        lines.push(format!(
            "Reading the logs took more than {} minutes, so only part of the window was read: a shorter --since reads less.",
            LOG_READ_TIMEOUT.as_secs() / 60
        ));
    }

    lines
}

// ============================================================================
// 2. SupportBundle.js
// ============================================================================

/// Endpoint for requesting the app's support bundle.
pub const SUPPORT_BUNDLE_PATH: &str = "/api/admin/health/support-bundle";
pub const ARCHIVE_PREFIX: &str = "oneuptime-support-";
pub const BUNDLE_LOG_LINES: usize = 1000;
pub const REDACTED: &str = "[redacted]";
pub const SHORTEST_HIDDEN_VALUE: usize = 6;
const SECRET_FILE_MAX_BYTES: u64 = 64 * 1024;
const BUNDLE_TIMEOUT: Duration = Duration::from_secs(120);
const BUNDLE_MAX_BYTES: usize = 64 * 1024 * 1024;
const APP_BUNDLE_COMMAND_TIMEOUT: Duration = Duration::from_secs(150);

const INSPECT_FORMAT: &str = "{{.Name}} state={{.State.Status}} health={{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}} exit-code={{.State.ExitCode}} oom-killed={{.State.OOMKilled}} restarts={{.RestartCount}} started={{.State.StartedAt}} finished={{.State.FinishedAt}} image={{.Config.Image}} image-id={{.Image}} error={{.State.Error}}";

/// Exact alternatives from `packages/Common/Utils/SecretPatterns.json`.
const SECRET_SETTING_NAME_ALTERNATIVES: &[&str] = &[
    "PASSWORD",
    "PASSPHRASE",
    "SECRET",
    "TOKEN",
    "PRIVATE",
    "CREDENTIAL",
    "APIKEY",
    "_KEY",
    "HEADERS",
    "CERT",
    "_CA$",
    "_SSL",
    "AUTH",
    "WEBHOOK",
    "HEARTBEAT_URL",
    "CONNECTION_STRING",
];

const SECRET_SETTING_NAME_EXCEPTIONS: &[&str] = &[
    "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
    "DISABLE_MCP_OAUTH",
    "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
];

/// Whether a setting name matches `SecretPatterns.json::secretSettingNames`.
pub fn is_secret_setting_name(name: &str) -> bool {
    if SECRET_SETTING_NAME_EXCEPTIONS.contains(&name) {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    SECRET_SETTING_NAME_ALTERNATIVES
        .iter()
        .any(|alt| match alt.strip_suffix('$') {
            Some(suffix) => upper.ends_with(suffix),
            None => upper.contains(alt),
        })
}

/// Values to hide wherever they appear in bundle text, sorted longest-first (`hiddenValuesOf`).
pub fn hidden_values_of(values: &[String]) -> Vec<String> {
    let mut hidden: Vec<String> = Vec::new();
    let mut add = |raw: &str| {
        let value = raw.trim();
        if value.len() < SHORTEST_HIDDEN_VALUE
            || value.eq_ignore_ascii_case("true")
            || value.eq_ignore_ascii_case("false")
            || is_placeholder_value(value)
        {
            return;
        }
        let escaped = serde_json::to_string(value)
            .ok()
            .and_then(|s| {
                s.strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| value.to_string());
        for form in [value.to_string(), escaped] {
            if !hidden.contains(&form) {
                hidden.push(form);
            }
        }
    };
    for value in values {
        add(value);
        if value.contains('\n') {
            for line in value.split('\n') {
                add(line);
            }
        }
    }
    hidden.sort_by_key(|a| std::cmp::Reverse(a.len()));
    hidden
}

/// Collects secret setting values from `config.env` plus readable `*_FILE` secrets (`secretValuesOf`).
pub fn secret_values_of(settings: &Settings, cwd: &Path) -> Vec<String> {
    let mut values = Vec::new();
    for name in settings.keys() {
        let Some(value) = settings.get(name) else {
            continue;
        };
        if let Some(base) = name.strip_suffix("_FILE") {
            if is_secret_setting_name(base) {
                let file_str = value.trim();
                if !file_str.is_empty() {
                    let path = if Path::new(file_str).is_absolute() {
                        PathBuf::from(file_str)
                    } else {
                        cwd.join(file_str)
                    };
                    if let Ok(meta) = fs::metadata(&path) {
                        if meta.is_file() && meta.len() <= SECRET_FILE_MAX_BYTES {
                            if let Ok(held) = fs::read_to_string(&path) {
                                values.push(held);
                            }
                        }
                    }
                }
            }
        }
        if is_secret_setting_name(name) {
            values.push(value.to_string());
        }
    }
    values
}

/// Replaces `UPPER_SECRET_KEY=val` / `UPPER_SECRET_KEY: val` in free text (`settingsHiddenIn`).
pub fn settings_hidden_in(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| if c == '\t' || c == '\r' { ' ' } else { c })
        .collect();
    let bytes = plain.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut emitted = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if !bytes[i].is_ascii_uppercase() {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_uppercase() || bytes[i].is_ascii_digit() || bytes[i] == b'_')
        {
            i += 1;
        }
        let name = &plain[name_start..i];
        let mut sep_end = i;
        while sep_end < bytes.len() && bytes[sep_end] == b' ' {
            sep_end += 1;
        }
        if sep_end >= bytes.len() || !matches!(bytes[sep_end], b'=' | b':') {
            continue;
        }
        sep_end += 1;
        while sep_end < bytes.len() && bytes[sep_end] == b' ' {
            sep_end += 1;
        }
        let value_at = sep_end;
        if value_at >= bytes.len() {
            break;
        }
        let val_rest = &plain[value_at..];
        let value_len = if let Some(after) = val_rest.strip_prefix('\'') {
            after.find('\'').map_or_else(
                || val_rest.find(' ').unwrap_or(val_rest.len()),
                |end| end + 2,
            )
        } else if let Some(after) = val_rest.strip_prefix('"') {
            after.find('"').map_or_else(
                || val_rest.find(' ').unwrap_or(val_rest.len()),
                |end| end + 2,
            )
        } else {
            val_rest.find(' ').unwrap_or(val_rest.len())
        };
        if value_len == 0 {
            i = name_start + 1;
            continue;
        }
        let end = value_at + value_len;
        let is_set_from_key = val_rest.starts_with("<set to the key ");
        if is_secret_setting_name(name) && !is_set_from_key {
            out.push_str(&text[emitted..value_at]);
            out.push_str(REDACTED);
        } else {
            out.push_str(&text[emitted..end]);
        }
        emitted = end;
        i = end;
    }
    out.push_str(&text[emitted..]);
    out
}

struct BundleSecretPatterns {
    user_password: Regex,
    user_password_in_list: Regex,
    s3_secret_key: Regex,
    s3_session_token: Regex,
    azure_account_key: Regex,
    table_function_password: Regex,
    database_engine_password: Regex,
    remote_password: Regex,
    credential_setting: Regex,
    credential_name_setting: Regex,
    credential_name_value: Regex,
    aws_access_key: Regex,
    azure_conn_key: Regex,
}

static BUNDLE_SECRET_PATTERNS: LazyLock<Option<BundleSecretPatterns>> = LazyLock::new(|| {
    const KW: &str = "password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential";
    const ARG: &str = r"(?:'(?:[^']|'')*'|`[^`]*`|[^\s,()'`]+)";
    const QUOTED_OR_UNCLOSED: &str = r"(?:'(?:[^']|'')*'|'[^\s,)]*)";
    const NON_ALNUM_QUOTED: &str =
        r"(?:'[A-Za-z0-9]*(?:[^A-Za-z0-9']|'')(?:[^']|'')*'|'(?:[^'\n]|'')*$)";
    const VAL: &str = r#"(?:'(?:[^']|'')*'|"[^"]*"|`[^`]*`|[^\s,)]+)"#;

    Some(BundleSecretPatterns {
        user_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:identified(?:\s+with\s+[a-z0-9_]+)?|[a-z0-9_]+_(?:password|hash))\s+by)(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        user_password_in_list: Regex::new(&format!(r"(?i)(,\s*by)(\s*){QUOTED_OR_UNCLOSED}")).ok()?,
        s3_secret_key: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:(?:s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi)\s*\(\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,|(?:s3cluster|icebergs3cluster|deltalakecluster|hudicluster)\s*\(\s*(?:'(?:[^']|'')*'|[^\s,()']+)\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,))(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        s3_session_token: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:(?:s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi)\s*\(\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,|(?:s3cluster|icebergs3cluster|deltalakecluster|hudicluster)\s*\(\s*(?:'(?:[^']|'')*'|[^\s,()']+)\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,))(\s*){NON_ALNUM_QUOTED}"
        ))
        .ok()?,
        azure_account_key: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:(?:azureblobstorage|azurequeue|icebergazure|deltalakeazure)\s*\(\s*(?:{ARG}\s*,\s*){{3}}{ARG}\s*,|(?:azureblobstoragecluster|icebergazurecluster|deltalakeazurecluster)\s*\(\s*(?:{ARG}\s*,\s*){{4}}{ARG}\s*,))(\s*){NON_ALNUM_QUOTED}"
        ))
        .ok()?,
        table_function_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:database\s+(?:if\s+not\s+exists\s+)?{ARG}(?:\s+on\s+cluster\s+{ARG})?\s+engine\s*=\s*(?:mysql|materializedmysql|postgresql|materializedpostgresql)\s*\(\s*(?:{ARG}\s*,\s*){{2}}{ARG}\s*,|engine\s*=\s*redis\s*\(\s*(?:{ARG}\s*,\s*){{1}}{ARG}\s*,|externaldistributed\s*\(\s*(?:{ARG}\s*,\s*){{4}}{ARG}\s*,|(?:mysql|postgresql|materializedpostgresql|mongodb|redis)\s*\(\s*(?:{ARG}\s*,\s*){{3}}{ARG}\s*,))(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        database_engine_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:mysql|materializedmysql|postgresql|materializedpostgresql)\s*\(\s*(?:{ARG}\s*,\s*){{2}}{ARG}\s*,)(\s*)'(?:[^']|'')*'(\s*\))"
        ))
        .ok()?,
        remote_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])(remote(?:secure)?\s*\(\s*{ARG}\s*,\s*(?:'(?:[^'.]|'')*\.(?:[^']|'')*'|[^\s,()'.]*\.[^\s,()']*|[^\s,()']+\s*\([^()]*\)|(?:'(?:[^'.]|'')*'|`[^`.]*`|[^\s,()'`.]+)\s*,\s*{ARG})\s*,\s*{ARG}\s*,)(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        credential_setting: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])({KW})((?:\s*=\s*|\s+)(?:(?:{KW})(?:\s*=\s*|\s+))*){VAL}"
        ))
        .ok()?,
        credential_name_setting: Regex::new(&format!(
            r"(?i)([A-Za-z0-9_])({KW})(\s*=\s*(?:(?:{KW})(?:\s*=\s*|\s+))*){VAL}"
        ))
        .ok()?,
        credential_name_value: Regex::new(&format!(
            r#"(?i)([A-Za-z0-9_])({KW})(\s+(?:(?:{KW})(?:\s*=\s*|\s+))*)(?:'(?:[^']|'')*'|"[^"]*"|`[^`]*`|[^b=\s,)][^\s,)]*|b[^y\s,)][^\s,)]*|by[^\s,)]+)"#
        ))
        .ok()?,
        aws_access_key: Regex::new(r"\bAKIA[0-9A-Z]{16}\b").ok()?,
        azure_conn_key: Regex::new(
            r"(?i)((?:accountkey|sharedaccesssignature|sharedaccesskey)\s*=\s*)[^\s;'\x22,)]+",
        )
        .ok()?,
    })
});

fn replace_all_regex(regex: &Regex, text: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in regex.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(with);
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

fn hide_prefixed_secret(regex: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let prefix = caps.get_group(1).map_or("", |s| &text[s.start..s.end]);
        let kept = caps.get_group(2).map_or("", |s| &text[s.start..s.end]);
        let sep = caps.get_group(3).map_or("", |s| &text[s.start..s.end]);
        let joiner = if sep.contains('=') { " = " } else { " " };
        out.push_str(&text[last..whole.start()]);
        out.push_str(prefix);
        out.push_str(kept);
        out.push_str(joiner);
        out.push_str("'***REDACTED***'");
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

fn hide_list_secret(regex: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let kept = caps.get_group(1).map_or("", |s| &text[s.start..s.end]);
        let sep = caps.get_group(2).map_or("", |s| &text[s.start..s.end]);
        let joiner = if sep.contains('=') { " = " } else { " " };
        out.push_str(&text[last..whole.start()]);
        out.push_str(kept);
        out.push_str(joiner);
        out.push_str("'***REDACTED***'");
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

fn hide_database_engine_secret(regex: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let prefix = caps.get_group(1).map_or("", |s| &text[s.start..s.end]);
        let kept = caps.get_group(2).map_or("", |s| &text[s.start..s.end]);
        let closing = caps.get_group(4).map_or(")", |s| &text[s.start..s.end]);
        out.push_str(&text[last..whole.start()]);
        out.push_str(prefix);
        out.push_str(kept);
        out.push_str(" '***REDACTED***'");
        out.push_str(closing);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

fn scrub_ddl_and_provider_secrets(line: &str) -> String {
    let Some(p) = BUNDLE_SECRET_PATTERNS.as_ref() else {
        return line.to_string();
    };
    let mut s = line.to_string();
    s = hide_prefixed_secret(&p.user_password, &s);
    s = hide_list_secret(&p.user_password_in_list, &s);
    s = hide_prefixed_secret(&p.s3_secret_key, &s);
    s = hide_prefixed_secret(&p.s3_session_token, &s);
    s = hide_prefixed_secret(&p.azure_account_key, &s);
    s = hide_prefixed_secret(&p.table_function_password, &s);
    s = hide_database_engine_secret(&p.database_engine_password, &s);
    s = hide_prefixed_secret(&p.remote_password, &s);
    s = hide_prefixed_secret(&p.credential_setting, &s);
    s = hide_prefixed_secret(&p.credential_name_setting, &s);
    s = hide_prefixed_secret(&p.credential_name_value, &s);
    s = replace_all_regex(&p.aws_access_key, &s, "***REDACTED***");

    let mut azure_out = String::with_capacity(s.len());
    let mut last = 0;
    for caps in p.azure_conn_key.captures_iter(&s) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let keep = caps
            .get_group(1)
            .map_or("", |span| &s[span.start..span.end]);
        azure_out.push_str(&s[last..whole.start()]);
        azure_out.push_str(keep);
        azure_out.push_str("***REDACTED***");
        last = whole.end();
    }
    azure_out.push_str(&s[last..]);
    azure_out
}

/// Scrubs hidden values, credential/token patterns, and secret env assignments from text.
pub fn scrub_bundle_text(text: &str, hidden_values: &[String]) -> String {
    let mut scrubbed = text.to_string();
    for val in hidden_values {
        if !val.is_empty() {
            scrubbed = scrubbed.replace(val.as_str(), REDACTED);
        }
    }
    scrubbed
        .split('\n')
        .map(|line| {
            let ddl_clean = scrub_ddl_and_provider_secrets(line);
            let clean = ou_log_redaction::redact_log_string(&ddl_clean);
            settings_hidden_in(&clean)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Recursively scrubs every string and key inside a JSON value (`scrubbedJsonOf`).
pub fn scrubbed_json_of(value: &Value, hidden_values: &[String]) -> Value {
    match value {
        Value::String(s) => Value::String(scrub_bundle_text(s, hidden_values)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrubbed_json_of(item, hidden_values))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    scrub_bundle_text(k, hidden_values),
                    scrubbed_json_of(v, hidden_values),
                );
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Redacts secret values in `config.env` while preserving structure (`redactedConfigOf`).
pub fn redacted_config_of(raw_config: &str, hidden_values: &[String]) -> String {
    raw_config
        .split('\n')
        .map(|line| {
            let (body, ending) = split_line_ending(line);
            let Some(eq) = body.find('=') else {
                return format!("{}{ending}", scrub_bundle_text(body, hidden_values));
            };
            let lhs = &body[..eq];
            let rhs = &body[eq + 1..];
            // Parse optional leading whitespace, `#`, `export `, and key name.
            let mut prefix_end = 0usize;
            let bytes = lhs.as_bytes();
            while prefix_end < bytes.len() && bytes[prefix_end].is_ascii_whitespace() {
                prefix_end += 1;
            }
            if bytes.get(prefix_end) == Some(&b'#') {
                prefix_end += 1;
                while prefix_end < bytes.len() && bytes[prefix_end].is_ascii_whitespace() {
                    prefix_end += 1;
                }
            }
            if lhs[prefix_end..].starts_with("export")
                && lhs[prefix_end + 6..]
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_whitespace())
            {
                prefix_end += 6;
                while prefix_end < bytes.len() && bytes[prefix_end].is_ascii_whitespace() {
                    prefix_end += 1;
                }
            }
            let key_raw = lhs[prefix_end..].trim_end();
            let valid_key = !key_raw.is_empty()
                && key_raw
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && key_raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_');
            if !valid_key {
                return format!("{}{ending}", scrub_bundle_text(body, hidden_values));
            }
            let ws_after_eq = rhs.len() - rhs.trim_start().len();
            let eq_and_ws = format!("={}", &rhs[..ws_after_eq]);
            let val_part = &rhs[ws_after_eq..];
            if !is_secret_setting_name(key_raw) {
                return format!(
                    "{lhs}{eq_and_ws}{}{ending}",
                    scrub_bundle_text(val_part, hidden_values)
                );
            }
            let unq = unquoted(val_part.trim());
            let trimmed_unq = unq.trim();
            if trimmed_unq.is_empty()
                || trimmed_unq.eq_ignore_ascii_case("true")
                || trimmed_unq.eq_ignore_ascii_case("false")
            {
                return line.to_string();
            }
            format!("{lhs}{eq_and_ws}{REDACTED}{ending}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Builds the support bundle archive base name (`archiveNameOf`).
pub fn archive_name_of(host: &str, now: DateTime<Utc>) -> String {
    let lower = host.to_ascii_lowercase();
    let without_port = match lower.rfind(':') {
        Some(colon) if lower[colon + 1..].bytes().all(|b| b.is_ascii_digit()) => &lower[..colon],
        _ => lower.as_str(),
    };
    let mut sanitized = String::new();
    let mut in_dash = false;
    for ch in without_port.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '-') {
            sanitized.push(ch);
            in_dash = false;
        } else if !in_dash {
            sanitized.push('-');
            in_dash = true;
        }
    }
    let trimmed = sanitized.trim_matches(|c| c == '.' || c == '-');
    let name: String = trimmed.chars().take(63).collect();
    let name = if name.is_empty() {
        "oneuptime".to_string()
    } else {
        name
    };
    let time = now.format("%Y%m%dT%H%M%SZ");
    format!("{ARCHIVE_PREFIX}{name}-{time}")
}

fn octal_field(number: u64, length: usize) -> String {
    let digits = format!("{number:o}");
    let pad = length.saturating_sub(1).saturating_sub(digits.len());
    format!("{}{digits}", "0".repeat(pad))
}

fn write_slice(buf: &mut [u8], offset: usize, max_len: usize, data: &[u8]) {
    let len = data.len().min(max_len);
    buf[offset..offset + len].copy_from_slice(&data[..len]);
}

/// Builds a 512-byte ustar header (`tarHeaderOf`).
fn tar_header_of(folder: &str, name: &str, size: usize, mtime: u64) -> [u8; 512] {
    let mut header = [0_u8; 512];
    write_slice(&mut header, 0, 100, name.as_bytes());
    write_slice(&mut header, 100, 7, octal_field(0o600, 8).as_bytes());
    write_slice(&mut header, 108, 7, octal_field(0, 8).as_bytes());
    write_slice(&mut header, 116, 7, octal_field(0, 8).as_bytes());
    write_slice(
        &mut header,
        124,
        11,
        octal_field(size as u64, 12).as_bytes(),
    );
    write_slice(&mut header, 136, 11, octal_field(mtime, 12).as_bytes());
    write_slice(&mut header, 148, 8, b"        ");
    header[156] = b'0';
    write_slice(&mut header, 257, 8, b"ustar\x0000");
    write_slice(&mut header, 345, 155, folder.as_bytes());

    let sum: u64 = header.iter().map(|&b| u64::from(b)).sum();
    let checksum = format!("{}\0 ", octal_field(sum, 7));
    write_slice(&mut header, 148, 8, checksum.as_bytes());
    header
}

/// Packs `(name, text)` entries into a ustar tar archive rooted under `folder` (`tarOf`).
pub fn tar_of(folder: &str, files: &[(String, String)], mtime: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, text) in files {
        let data = text.as_bytes();
        out.extend_from_slice(&tar_header_of(folder, name, data.len(), mtime));
        out.extend_from_slice(data);
        let padding = (512 - (data.len() % 512)) % 512;
        if padding > 0 {
            out.resize(out.len() + padding, 0);
        }
    }
    out.resize(out.len() + 1024, 0);
    out
}

fn gzip_bytes(data: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    encoder.finish()
}

fn size_words_of(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as usize)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn command_text(runner: &dyn Runner, cmd: &Command) -> String {
    let shown = format!("$ {}", cmd.shown());
    let res = runner.run(cmd);
    if res.succeeded() {
        return format!("{shown}\n{}", res.stdout);
    }
    let why = res.error.clone().unwrap_or_else(|| {
        let stderr = res.stderr.trim();
        if !stderr.is_empty() {
            stderr.to_string()
        } else {
            format!("exit status {}", res.code())
        }
    });
    format!("{shown}\n(failed: {why})\n{}", res.stdout)
}

fn container_files_of(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    service_names: &[String],
) -> Vec<(String, String)> {
    let exported = env.exported();
    let in_compose =
        |args: Vec<String>| -> Command { compose(folder, env, &args).timeout(COMMAND_TIMEOUT) };
    let in_docker = |args: Vec<String>| -> Command {
        Command::new("docker", args)
            .envs(&exported)
            .cwd(folder.to_path_buf())
            .timeout(COMMAND_TIMEOUT)
    };

    let ps_text = [
        command_text(runner, &in_compose(words(&["ps", "--all"]))),
        command_text(runner, &in_docker(words(&["system", "df"]))),
    ]
    .join("\n");
    let mut files = vec![("containers/ps.txt".to_string(), ps_text)];

    let ids_res = runner.run(&in_compose(words(&["ps", "--all", "--quiet"])));
    let container_ids: Vec<String> = if ids_res.succeeded() {
        ids_res
            .stdout
            .split('\n')
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    let inspect_text = if container_ids.is_empty() {
        "docker compose ps listed no container of this install.\n".to_string()
    } else {
        let mut args = vec![
            "inspect".to_string(),
            "--format".to_string(),
            INSPECT_FORMAT.to_string(),
        ];
        args.extend(container_ids);
        command_text(runner, &in_docker(args))
    };
    files.push(("containers/inspect.txt".to_string(), inspect_text));

    let tail = BUNDLE_LOG_LINES.to_string();
    let logs_of = |extra: &[&str]| -> String {
        let mut args = vec![
            "logs".to_string(),
            "--no-color".to_string(),
            "--timestamps".to_string(),
            "--tail".to_string(),
            tail.clone(),
        ];
        args.extend(extra.iter().map(|s| (*s).to_string()));
        command_text(runner, &in_compose(args))
    };

    if service_names.is_empty() {
        files.push(("containers/all.log".to_string(), logs_of(&[])));
    }
    for service in service_names {
        let safe: String = service
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        files.push((format!("containers/{safe}.log"), logs_of(&[service])));
    }
    files
}

fn versions_text_of(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    settings: &Settings,
    release: Option<&str>,
    docker_works: bool,
) -> String {
    let app_tag = settings.trimmed("APP_TAG");
    let app_tag_shown = if app_tag.is_empty() {
        "(not set)"
    } else {
        &app_tag
    };
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let mut lines = vec![
        format!(
            "OneUptime the server runs: {}",
            release.unwrap_or("(it did not answer)")
        ),
        format!("APP_TAG in config.env: {app_tag_shown}"),
        format!(
            "This server: {} ({}), {cpus} CPUs, oneuptime {}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            env!("CARGO_PKG_VERSION")
        ),
        String::new(),
        command_text(
            runner,
            &Command::new("git", ["describe", "--tags", "--always"])
                .cwd(folder.to_path_buf())
                .timeout(COMMAND_TIMEOUT),
        ),
    ];
    if docker_works {
        let exported = env.exported();
        lines.push(command_text(
            runner,
            &Command::new("docker", ["version"])
                .envs(&exported)
                .cwd(folder.to_path_buf())
                .timeout(COMMAND_TIMEOUT),
        ));
        lines.push(command_text(
            runner,
            &compose(folder, env, &words(&["version"])).timeout(COMMAND_TIMEOUT),
        ));
        lines.push(command_text(
            runner,
            &compose(folder, env, &words(&["images"])).timeout(COMMAND_TIMEOUT),
        ));
    } else {
        lines.push(
            "Docker did not answer, so its release and the images' are not here.".to_string(),
        );
    }
    format!("{}\n", lines.join("\n"))
}

fn is_json_object_answer(answer: Option<&Answer>) -> bool {
    answer.is_some_and(|a| a.status == 200 && a.json.as_ref().is_some_and(Value::is_object))
}

fn why_no_bundle_of_asked(answer: &Asked, where_str: &str) -> String {
    match answer {
        Err(code) => format!("{where_str}: {code}"),
        Ok(ans) => why_no_bundle_of_status(ans.status, where_str),
    }
}

fn why_no_bundle_of_status(status: u16, where_str: &str) -> String {
    match status {
        404 => format!(
            "{where_str}: this OneUptime is older than this way of asking for its bundle (HTTP 404); npm run update brings it"
        ),
        400 | 401 | 403 => format!(
            "{where_str}: OneUptime refused the ONEUPTIME_SECRET it was asked with (HTTP {status}); npm run doctor says why"
        ),
        200 => format!("{where_str}: its answer was cut short, or was no JSON"),
        other => format!("{where_str}: HTTP {other}"),
    }
}

fn why_no_bundle_of_app(inside: Option<&AppAnswer>) -> String {
    let where_str = "inside the app's container";
    match inside {
        None => format!("it was not asked {where_str}"),
        Some(AppAnswer::Skipped {
            key_file: Some(file),
            key_file_error: Some(err),
        }) => format!(
            "the app's container could not read the key's file, {file} (ONEUPTIME_SECRET_FILE: {err}), so it was not asked {where_str}"
        ),
        Some(AppAnswer::Skipped {
            key_file: Some(file),
            key_file_error: None,
        }) => format!(
            "the key in {file}, which ONEUPTIME_SECRET_FILE names in the app's container, is one OneUptime refuses, so it was not asked {where_str}"
        ),
        Some(AppAnswer::Skipped { key_file: None, .. }) => format!(
            "the app's container runs with an ONEUPTIME_SECRET OneUptime refuses, so it was not asked {where_str}"
        ),
        Some(AppAnswer::Failed { code, .. }) => format!("{where_str}: {code}"),
        Some(AppAnswer::Answered { answer, .. }) if answer.status == 200 => {
            "inside the app's container: its answer is larger than the 24 MB read there".to_string()
        }
        Some(AppAnswer::Answered { answer, .. }) => {
            why_no_bundle_of_status(answer.status, where_str)
        }
    }
}

async fn ask_for_the_bundle(
    settings: &Settings,
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    docker_works: bool,
    running_services: &[String],
) -> Result<Value, String> {
    let ingress = ingress_of(settings);
    let secret = settings.trimmed("ONEUPTIME_SECRET");
    let mut answer: Option<Asked> = None;
    if !secret.is_empty() && !is_placeholder_value(&secret) {
        if let Ok(encoded) = encode_cluster_key_header_value(&secret) {
            let req = Request {
                method: reqwest::Method::POST,
                url: format!("{}{SUPPORT_BUNDLE_PATH}", ingress.url),
                host: ingress.host,
                headers: vec![(CLUSTER_KEY_HEADER.to_string(), encoded)],
                body: None,
                limit: BUNDLE_MAX_BYTES,
                timeout: BUNDLE_TIMEOUT,
                ca: None,
            };
            answer = Some(ask(&req).await);
        }
    }

    if let Some(Ok(ref ans)) = answer {
        if is_json_object_answer(Some(ans)) {
            if let Some(json) = &ans.json {
                return Ok(json.clone());
            }
        }
    }

    let at_ingress = match &answer {
        Some(asked) => why_no_bundle_of_asked(asked, &format!("at {}", ingress.url)),
        None => {
            "config.env's ONEUPTIME_SECRET is empty or a value OneUptime ships, which it refuses"
                .to_string()
        }
    };

    if !docker_works || !running_services.iter().any(|s| s == APP_SERVICE) {
        return Err(format!(
            "{at_ingress}, and the app's container is not running"
        ));
    }

    let inside = app_answer_of(
        &runner.run(
            &compose(
                folder,
                env,
                &words(&[
                    "exec",
                    "-T",
                    APP_SERVICE,
                    "oneuptime",
                    "in-container",
                    "support-bundle",
                ]),
            )
            .timeout(APP_BUNDLE_COMMAND_TIMEOUT),
        ),
    );
    if let Some(AppAnswer::Answered { ref answer, .. }) = inside {
        if is_json_object_answer(Some(answer)) {
            if let Some(json) = &answer.json {
                return Ok(json.clone());
            }
        }
    }
    Err(format!(
        "{at_ingress}; {}",
        why_no_bundle_of_app(inside.as_ref())
    ))
}

/// Written support bundle metadata.
#[derive(Debug, Clone)]
pub struct WrittenBundle {
    pub file: PathBuf,
    pub bytes: usize,
    pub missing: Vec<String>,
}

/// Inputs for [`write_support_bundle`].
pub struct BundleInputs<'a> {
    pub folder: &'a Path,
    pub settings: &'a Settings,
    pub raw_config: &'a str,
    pub runner: &'a dyn Runner,
    pub env: &'a Environment,
    pub docker_works: bool,
    pub service_names: &'a [String],
    pub running_services: &'a [String],
    pub server_answer: Option<&'a Value>,
    pub said: &'a [String],
    pub now: DateTime<Utc>,
    pub hostname: Option<&'a str>,
}

impl std::fmt::Debug for BundleInputs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BundleInputs")
            .field("folder", &self.folder)
            .field("docker_works", &self.docker_works)
            .field("service_names", &self.service_names)
            .field("running_services", &self.running_services)
            .field("now", &self.now)
            .field("hostname", &self.hostname)
            .finish_non_exhaustive()
    }
}

/// Builds and writes `oneuptime-support-<host>-<UTC>.tar.gz` (mode `0o600`),
/// scrubbing every secret, and appends summary lines to `output_lines` (`writeSupportBundle`).
pub async fn write_support_bundle(
    inputs: &BundleInputs<'_>,
    output_lines: &mut Vec<String>,
) -> Option<WrittenBundle> {
    let secret_vals = secret_values_of(inputs.settings, inputs.folder);
    let hidden = hidden_values_of(&secret_vals);

    let host_for_name = {
        let h = inputs.settings.trimmed("HOST");
        if !h.is_empty() {
            h
        } else if let Some(h) = inputs.hostname {
            h.to_string()
        } else {
            super::quickstart::system_hostname()
        }
    };
    let name = archive_name_of(&host_for_name, inputs.now);

    let mut files: Vec<(String, String)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();

    let bundle_res = ask_for_the_bundle(
        inputs.settings,
        inputs.runner,
        inputs.folder,
        inputs.env,
        inputs.docker_works,
        inputs.running_services,
    )
    .await;

    let server_obj = inputs.server_answer.filter(|v| v.is_object()).or_else(|| {
        bundle_res
            .as_ref()
            .ok()
            .and_then(|b| b.get("doctor"))
            .filter(|v| v.is_object())
    });

    if let Some(server) = server_obj {
        let mut checks = server.clone();
        if let Value::Object(ref mut map) = checks {
            map.remove("addressProof");
        }
        let scrubbed = scrubbed_json_of(&checks, &hidden);
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&scrubbed).unwrap_or_default()
        );
        files.push(("doctor.json".to_string(), text));
    } else {
        missing.push("doctor.json, as OneUptime did not answer its checks".to_string());
    }

    match &bundle_res {
        Ok(bundle) => {
            let scrubbed = scrubbed_json_of(bundle, &hidden);
            let text = format!(
                "{}\n",
                serde_json::to_string_pretty(&scrubbed).unwrap_or_default()
            );
            files.push(("bundle.json".to_string(), text));
        }
        Err(why) => {
            missing.push(format!("bundle.json ({why})"));
        }
    }

    if inputs.docker_works {
        for (file_name, text) in container_files_of(
            inputs.runner,
            inputs.folder,
            inputs.env,
            inputs.service_names,
        ) {
            files.push((file_name, scrub_bundle_text(&text, &hidden)));
        }
    } else {
        missing.push("containers/, as Docker did not answer".to_string());
    }

    files.push((
        "config/config.env".to_string(),
        redacted_config_of(inputs.raw_config, &hidden),
    ));

    let release = server_obj
        .and_then(|s| s.get("version"))
        .and_then(|v| v.get("current"))
        .and_then(Value::as_str);
    let versions = versions_text_of(
        inputs.runner,
        inputs.folder,
        inputs.env,
        inputs.settings,
        release,
        inputs.docker_works,
    );
    files.push((
        "versions.txt".to_string(),
        scrub_bundle_text(&versions, &hidden),
    ));

    let contents_desc: [(&str, String); 6] = [
        ("report.txt", "what the doctor said above".to_string()),
        ("doctor.json", "OneUptime's own checks".to_string()),
        (
            "bundle.json",
            "OneUptime's support bundle, as Admin > OneUptime Health > Support downloads it"
                .to_string(),
        ),
        (
            "containers/",
            "docker compose ps, docker inspect, and the last 1,000 lines of each service's log"
                .to_string(),
        ),
        (
            "config/config.env",
            format!("config.env, each secret's value replaced by {REDACTED}"),
        ),
        (
            "versions.txt",
            "the releases of OneUptime, Docker, Compose and the images, and this server's"
                .to_string(),
        ),
    ];
    let listed_lines: Vec<String> = contents_desc
        .iter()
        .filter(|(prefix, _)| {
            *prefix == "report.txt" || files.iter().any(|(f, _)| f.starts_with(prefix))
        })
        .map(|(prefix, desc)| format!("  {prefix:<18} {desc}"))
        .collect();

    let mut about = vec![
        String::new(),
        format!(
            "This is {name}.tar.gz, written by npm run doctor -- --bundle at {}. It holds:",
            inputs.now.format("%Y-%m-%dT%H:%M:%S%.3fZ")
        ),
    ];
    about.extend(listed_lines.iter().cloned());
    for m in &missing {
        about.push(format!("  Not in it: {m}."));
    }

    let mut report_lines = inputs.said.to_vec();
    report_lines.extend(about);
    let report_text = format!("{}\n", scrub_bundle_text(&report_lines.join("\n"), &hidden));
    files.insert(0, ("report.txt".to_string(), report_text));

    let tar_bytes = tar_of(&name, &files, inputs.now.timestamp().max(0) as u64);
    let archive = match gzip_bytes(&tar_bytes) {
        Ok(bytes) => bytes,
        Err(err) => {
            output_lines.push(String::new());
            output_lines.push(format!("The support bundle could not be written ({err})."));
            return None;
        }
    };
    let file = inputs.folder.join(format!("{name}.tar.gz"));
    if let Err(err) = write_private_file(&file, &archive) {
        output_lines.push(String::new());
        output_lines.push(format!("The support bundle could not be written ({err})."));
        return None;
    }

    output_lines.push(String::new());
    output_lines.push(format!(
        "Support bundle: {} ({}). It holds:",
        file.display(),
        size_words_of(archive.len())
    ));
    output_lines.extend(listed_lines);
    for m in &missing {
        output_lines.push(format!("  Not in it: {m}."));
    }
    output_lines.push(format!(
        "Each secret is replaced by {REDACTED}, but the logs can name your users and what they monitor: read it before you share it. Nothing was sent anywhere: attach it to your support request yourself."
    ));

    Some(WrittenBundle {
        file,
        bytes: archive.len(),
        missing,
    })
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)
    }
}
