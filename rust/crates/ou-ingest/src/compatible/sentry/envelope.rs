//! The envelopes Sentry's SDKs send, as OpenTelemetry traces, logs and profiles.

use super::values::{hex_id, string_of, whole_number};
use super::*;
use crate::otlp_fields::{
    first_text, logs_by_origin, names_bytes, origin_resource, spans_by_origin,
};
use ou_telemetry::otlp_codec::{OtlpProfilesRequest, OtlpSpan, OtlpTracesRequest};
use std::collections::HashMap;

/// Where telemetry comes from: a service, its version, environment and host, and the name, version
/// and language of its SDK, "" for what is not said.
pub(super) type Origin = [String; 7];

const ORIGIN_ATTRIBUTES: [&str; 7] = [
    "service.name",
    "service.version",
    "deployment.environment.name",
    "host.name",
    "telemetry.sdk.name",
    "telemetry.sdk.version",
    "telemetry.sdk.language",
];

pub(super) const SCOPE_NAME: &str = "sentry";

/// The items that are kept: not sessions, attachments, replays and the like.
const KEPT_ITEMS: [&str; 9] = [
    "event",
    "transaction",
    "log",
    "span",
    "check_in",
    "feedback",
    "user_report",
    "profile",
    "profile_chunk",
];

/// The languages of the SDKs and of what is made from them: `sentry.java.android` is
/// `sentry.java`. The ones for frameworks that run in a browser and on a server say none.
const SDK_LANGUAGES: [(&str, &str); 19] = [
    ("sentry.python", "python"),
    ("sentry.javascript.node", "nodejs"),
    ("sentry.javascript.bun", "nodejs"),
    ("sentry.javascript.deno", "nodejs"),
    ("sentry.javascript.browser", "webjs"),
    ("sentry.javascript.react", "webjs"),
    ("sentry.javascript.vue", "webjs"),
    ("sentry.javascript.angular", "webjs"),
    ("sentry.javascript.svelte", "webjs"),
    ("sentry.javascript.ember", "webjs"),
    ("sentry.java", "java"),
    ("sentry.dotnet", "dotnet"),
    ("sentry.go", "go"),
    ("sentry.ruby", "ruby"),
    ("sentry.php", "php"),
    ("sentry.cocoa", "swift"),
    ("sentry.native", "cpp"),
    ("sentry.rust", "rust"),
    ("sentry.elixir", "erlang"),
];

/// What a request became, and the bytes of the items each signal came from.
#[derive(Debug, Default)]
pub(super) struct SentryTelemetry {
    /// The id the SDK is answered with: the envelope's, else that of its first event.
    pub(super) event_id: Option<String>,
    pub(super) traces: OtlpTracesRequest,
    pub(super) trace_bytes: u64,
    pub(super) logs: OtlpLogsRequest,
    pub(super) log_bytes: u64,
    pub(super) profiles: Vec<(OtlpProfilesRequest, u64)>,
}

/// What an envelope's header says for the items that do not say it themselves.
#[derive(Debug, Default)]
struct Defaults {
    event_id: Option<String>,
    release: String,
    environment: String,
    sdk_name: String,
    sdk_version: String,
}

/// The items of a request, translated one after another.
#[derive(Debug, Default)]
pub(super) struct Translation {
    pub(super) now_ns: u64,
    defaults: Defaults,
    event_id: Option<String>,
    spans: BTreeMap<Origin, Vec<OtlpSpan>>,
    logs: BTreeMap<Origin, Vec<OtlpLogRecord>>,
    /// The trace and the root span of each transaction by its event's id, for its profile.
    pub(super) transactions: HashMap<String, (String, String)>,
    unpacked: Unpacked,
    /// The bytes of the item being read, until something came of it.
    item_bytes: u64,
    trace_bytes: u64,
    log_bytes: u64,
}

/// Reads an envelope: a line of JSON, its header, then items, each a header line and what it
/// holds, which is as long as the header says or one line.
pub(super) fn read_envelope(
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<SentryTelemetry, BodyRefusal> {
    let mut json = Unpacked::default();
    let (header, mut rest) = split_line(body);
    let header = json_object(header, &mut json)?
        .ok_or_else(|| "The envelope header (its first line) is not a JSON object.".to_string())?;
    let defaults = Defaults {
        event_id: hex_id(&header["event_id"], 32),
        release: string_of(&header["trace"]["release"]).to_string(),
        environment: string_of(&header["trace"]["environment"]).to_string(),
        sdk_name: string_of(&header["sdk"]["name"]).to_string(),
        sdk_version: string_of(&header["sdk"]["version"]).to_string(),
    };
    let mut translation = Translation {
        now_ns: datetime_to_unix_nano(now),
        event_id: defaults.event_id.clone(),
        defaults,
        ..Translation::default()
    };
    let mut profiles = Vec::new();
    let mut number = 0;
    while !rest.is_empty() {
        let (line, after) = split_line(rest);
        rest = after;
        if line.iter().all(|byte| matches!(byte, b' ' | b'\t' | b'\r')) {
            continue;
        }
        number += 1;
        let header = json_object(line, &mut json)?
            .ok_or_else(|| format!("The header of item {number} is not a JSON object."))?;
        let held = match &header["length"] {
            Value::Null => {
                let (held, after) = split_line(rest);
                rest = after;
                held
            }
            length => {
                let length = whole_number(length).ok_or_else(|| {
                    format!("The length of item {number} is not a whole number of bytes.")
                })?;
                let (held, after) = usize::try_from(length)
                    .ok()
                    .and_then(|length| rest.split_at_checked(length))
                    .ok_or_else(|| {
                        format!(
                            "Item {number} says it is {length} bytes long, past the end of the envelope."
                        )
                    })?;
                rest = after.strip_prefix(b"\n").unwrap_or(after);
                held
            }
        };
        let kind = string_of(&header["type"]);
        if !KEPT_ITEMS.contains(&kind) {
            continue;
        }
        let Some(item) = json_object(held, &mut json)? else {
            continue;
        };
        translation.item_bytes = held.len() as u64;
        translation.count_names(&item)?;
        match kind {
            "log" => translation.log_item(&item)?,
            "span" => translation.span_item(&item)?,
            "check_in" => translation.check_in(&item)?,
            "feedback" => translation.feedback(&item)?,
            "user_report" => translation.user_report(&item)?,
            "profile" | "profile_chunk" => {
                profiles.push((item, kind == "profile_chunk", held.len()))
            }
            _ => translation.event(&item, kind == "transaction")?,
        }
    }
    // After every transaction, so that a profile finds the one it is of.
    let mut read = Vec::new();
    for (profile, is_chunk, bytes) in profiles {
        let profile = translation.profile(&profile, is_chunk)?;
        read.extend(profile.map(|profile| (profile, bytes as u64)));
    }
    Ok(translation.finish(read))
}

/// Reads an event that is sent without an envelope, as Sentry's oldest SDKs do.
pub(super) fn read_event(body: &[u8], now: DateTime<Utc>) -> Result<SentryTelemetry, BodyRefusal> {
    let event = json_object(body, &mut Unpacked::default())?
        .ok_or_else(|| "The body is not a JSON event.".to_string())?;
    let mut translation = Translation {
        now_ns: datetime_to_unix_nano(now),
        item_bytes: body.len() as u64,
        ..Translation::default()
    };
    translation.count_names(&event)?;
    translation.event(&event, false)?;
    Ok(translation.finish(Vec::new()))
}

/// The first line of `bytes`, and what follows its end.
fn split_line(bytes: &[u8]) -> (&[u8], &[u8]) {
    match bytes.iter().position(|byte| *byte == b'\n') {
        Some(end) => (&bytes[..end], &bytes[end + 1..]),
        None => (bytes, &[]),
    }
}

fn json_object(bytes: &[u8], json: &mut Unpacked) -> Result<Option<Value>, UnpackedTooLarge> {
    Ok(read_json(bytes, json)?.filter(Value::is_object))
}

impl Translation {
    /// An event's own id, else the envelope's, else a new one.
    pub(super) fn event_id_of(&mut self, event: &Value) -> String {
        let id = hex_id(&event["event_id"], 32)
            .or_else(|| self.defaults.event_id.clone())
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        self.event_id.get_or_insert_with(|| id.clone());
        id
    }

    /// Where something comes from that says its service, version, environment and host, and its
    /// SDK's name and version, "" for what the envelope's header is to say.
    pub(super) fn origin(&self, said: [&str; 6], platform: &str) -> Origin {
        let [service, release, environment, host, sdk_name, sdk_version] = said;
        let defaults = &self.defaults;
        let sdk_version = match sdk_name {
            "" => &defaults.sdk_version,
            _ => sdk_version,
        };
        let sdk_name = first_text([sdk_name, &defaults.sdk_name]);
        let release = first_text([release, &defaults.release]);
        // "checkout@1.4.2" is a release of the service "checkout".
        let service_of_release = match release.rsplit_once('@') {
            Some((service, version)) if !version.is_empty() => js::trim(service),
            _ => "",
        };
        [
            first_text([service, service_of_release]),
            release.clone(),
            first_text([environment, &defaults.environment]),
            host.to_string(),
            sdk_name.clone(),
            sdk_version.to_string(),
            language_of(platform, &sdk_name),
        ]
    }

    pub(super) fn add_span(
        &mut self,
        origin: Origin,
        span: OtlpSpan,
    ) -> Result<(), UnpackedTooLarge> {
        self.count_record_of(&origin)?;
        self.trace_bytes += std::mem::take(&mut self.item_bytes);
        self.spans.entry(origin).or_default().push(span);
        Ok(())
    }

    pub(super) fn add_log(
        &mut self,
        origin: Origin,
        log: OtlpLogRecord,
    ) -> Result<(), UnpackedTooLarge> {
        self.count_record_of(&origin)?;
        self.log_bytes += std::mem::take(&mut self.item_bytes);
        self.logs.entry(origin).or_default().push(log);
        Ok(())
    }

    /// Counts a record, which has a copy of where it comes from.
    pub(super) fn count_record_of(&mut self, origin: &Origin) -> Result<(), UnpackedTooLarge> {
        let shared = texts_bytes(origin.iter().map(String::as_str));
        self.unpacked.records(1, shared)
    }

    /// Counts the names of the fields of an item or a span, each of which becomes an attribute
    /// with the whole path to it.
    pub(super) fn count_names(&mut self, item: &Value) -> Result<(), UnpackedTooLarge> {
        self.unpacked.add(item.as_object().map_or(0, names_bytes))
    }

    fn finish(self, profiles: Vec<(OtlpProfilesRequest, u64)>) -> SentryTelemetry {
        SentryTelemetry {
            event_id: self.event_id,
            traces: spans_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, self.spans),
            trace_bytes: self.trace_bytes,
            logs: logs_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, self.logs),
            log_bytes: self.log_bytes,
            profiles,
        }
    }
}

/// The language of a platform as OpenTelemetry names it, by which stack traces are read, or that
/// of the SDK when the platform says none.
fn language_of(platform: &str, sdk_name: &str) -> String {
    let platform = platform.to_lowercase();
    match platform.as_str() {
        "node" => "nodejs",
        "javascript" => "webjs",
        "kotlin" | "scala" | "groovy" | "clojure" => "java",
        "csharp" => "dotnet",
        "elixir" => "erlang",
        "cocoa" | "objc" => "swift",
        "native" => "cpp",
        "" | "other" => {
            let sdk = sdk_name.to_lowercase();
            let mut languages = SDK_LANGUAGES.iter();
            languages
                .find(|(name, _)| is_part_of(&sdk, name))
                .map_or("", |(_, language)| language)
        }
        platform => platform,
    }
    .to_string()
}

pub(super) fn origin_resource_of(origin: &Origin) -> OtlpResource {
    origin_resource(&ORIGIN_ATTRIBUTES, origin)
}

/// Whether a dotted name is `whole` or a part of it: `db.query` is one of `db`.
pub(super) fn is_part_of(name: &str, whole: &str) -> bool {
    name.strip_prefix(whole)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}
