//! Code that writes sensitive data to telemetry (Node's
//! `ProductionReview/SensitiveData/TelemetryWriteRules.ts` at `9d77202ce4e`).
//!
//! The lines a pull request adds to a service's code are read for six kinds of call, in every
//! language a service is written in: a log call; a span's or an event's attribute, a tag on a
//! span; a metric's label; a prompt sent to an AI provider; an exception (the message an error is
//! made with - thrown, raised or returned - and what an error tracker is handed with one, or a
//! span's recorded exception); and a recorded session's identity, which a web or mobile app's
//! front end gives its session recorder or product analytics SDK, and the tags OneUptime's
//! recorder is handed.
//!
//! What each is handed is read ([`super::code`]): the names it is handed, the keys they go in
//! under, and what its strings interpolate. A name or a key that a data type's hints point at
//! ([`SensitiveNameMatcher`]) is a candidate, and so is a whole request body, its headers or
//! cookies, or a whole user record. What is no leak is left out here already: a value passed
//! through a function that hashes, masks or redacts it; a key whose value is a literal, or
//! plainly another thing (`{ email: user.id }`); a value only asked about (`!!email`); a line
//! marked `oneuptime:not-sensitive`. A candidate holds where production would keep what the line
//! writes (`location`), so what production's telemetry already holds there can be named beside it.

mod extractor;
#[cfg(test)]
mod tests;

pub use extractor::*;

use std::collections::HashSet;

use ou_ai::production_review::sensitive_report::{SensitiveDataSink, SENSITIVE_DATA_LIMITS};
use ou_data_classifier::js::JsString;
use ou_database_agent::js::utf16_prefix;

use super::code::{
    last_part_of, receiver_of, tokenize, CodeLanguage, CodeToken, CodeTokenKind, TokenizeInput,
};
use super::names::SensitiveNameMatcher;

/// The lines of one call's arguments read, and of a prompt's.
pub(super) const MAX_CALL_LINES: usize = 20;
pub(super) const MAX_PROMPT_CALL_LINES: usize = 40;

/// The lines of one file read for calls.
pub(super) const MAX_LINES_READ: usize = 4000;

/// The methods a log call is made with, lower case.
pub(super) const LOG_METHODS: &[&str] = &[
    "info",
    "debug",
    "warn",
    "warning",
    "error",
    "fatal",
    "trace",
    "log",
    "critical",
    "crit",
    "exception",
    "notice",
    "verbose",
    "silly",
    "emerg",
    "alert",
    "infof",
    "debugf",
    "warnf",
    "warningf",
    "errorf",
    "fatalf",
    "tracef",
    "printf",
    "println",
    "print",
    "infow",
    "debugw",
    "warnw",
    "errorw",
    "fatalw",
    "loginformation",
    "logdebug",
    "logwarning",
    "logerror",
    "logcritical",
    "logtrace",
    "information",
];

/// What a log call's receiver is called, lower case.
pub(super) const LOG_RECEIVERS: &[&str] = &[
    "log",
    "logger",
    "logging",
    "console",
    "slog",
    "zap",
    "zlog",
    "zerolog",
    "logrus",
    "winston",
    "pino",
    "bunyan",
    "structlog",
    "loguru",
    "logr",
    "klog",
    "glog",
    "seelog",
    "log4j",
    "log4js",
    "timber",
    "napier",
    "spdlog",
];

/// The macros of Rust's log and tracing crates, and Elixir's Logger's functions.
pub(super) const LOG_MACROS: &[&str] = &["info", "debug", "warn", "error", "trace", "event"];

/// A span's, an event's or a trace's setters, lower case.
pub(super) const SPAN_METHODS: &[&str] = &[
    "setattribute",
    "setattributes",
    "set_attribute",
    "set_attributes",
    "addevent",
    "add_event",
    "settag",
    "settags",
    "set_tag",
    "set_tags",
    "startspan",
    "startactivespan",
    "start_span",
    "start_as_current_span",
    "withattributes",
];

/// A tracer's user, on the trace's root span: Datadog's `tracer.setUser`.
pub(super) const SPAN_USER_METHODS: &[&str] = &["setuser", "set_user"];

/// An error tracker, by a part of the receiver it is called on, lower case.
pub(super) const ERROR_TRACKER_RECEIVERS: &[&str] = &[
    "sentry",
    "sentry_sdk",
    "sentrysdk",
    "raven",
    "bugsnag",
    "rollbar",
    "honeybadger",
    "airbrake",
    "newrelic",
    "raygun",
    "appsignal",
    "crashlytics",
    "trackjs",
    "errortracker",
    "errorreporter",
    "errorreporting",
];

/// Sentry's scope and hub, which are only named so.
pub(super) const ERROR_SCOPE_RECEIVERS: &[&str] = &["scope", "hub", "sentryscope", "sentryhub"];

/// An error tracker's setters, which every report after them carries.
pub(super) const ERROR_SCOPE_METHODS: &[&str] = &[
    "setuser",
    "set_user",
    "settag",
    "settags",
    "set_tag",
    "set_tags",
    "setextra",
    "setextras",
    "set_extra",
    "set_extras",
    "setcontext",
    "set_context",
    "addbreadcrumb",
    "add_breadcrumb",
    "user_context",
    "set_user_context",
    "extra_context",
    "set_extra_context",
    "tags_context",
    "set_tags_context",
    "addmetadata",
    "add_metadata",
];

/// What an error tracker reports with, besides its setters: read on a tracker only.
pub(super) const ERROR_TRACKER_REPORTS: &[&str] = &[
    "captureexception",
    "capture_exception",
    "capturemessage",
    "capture_message",
    "captureevent",
    "capture_event",
    "notify",
    "noticeerror",
    "notice_error",
    "report",
    "error",
    "critical",
    "warning",
    "warn",
    "info",
    "debug",
    "log",
];

/// `ERROR_TRACKER_METHODS`: the setters and the reports.
pub(super) fn is_error_tracker_method(method: &str) -> bool {
    ERROR_SCOPE_METHODS.contains(&method) || ERROR_TRACKER_REPORTS.contains(&method)
}

/// The calls that report an exception, whatever they are called on - or on nothing.
pub(super) const ERROR_REPORT_METHODS: &[&str] = &[
    "captureexception",
    "capture_exception",
    "capturemessage",
    "capture_message",
    "captureevent",
    "capture_event",
    "recordexception",
    "record_exception",
    "trackexception",
    "track_exception",
    "noticeerror",
    "notice_error",
    "addexception",
    "addmetadata",
    "add_metadata",
    "addbreadcrumb",
    "add_breadcrumb",
];

/// Sentry's setters as Python imports them on their own: snake case only.
pub(super) const BARE_ERROR_SCOPE_FUNCTIONS: &[&str] = &[
    "set_user",
    "set_tag",
    "set_tags",
    "set_extra",
    "set_extras",
    "set_context",
];

/// Functions that stop the program with a message, called on nothing.
pub(super) const BARE_EXCEPTION_FUNCTIONS: &[&str] = &["panic", "fatalerror", "abort"];

/// Go's ways to make an error with a message, by the method, on any receiver...
pub(super) const ERROR_FORMAT_METHODS: &[&str] = &["errorf", "newf"];

/// ...and these on an errors package.
pub(super) const ERRORS_PACKAGE_METHODS: &[&str] =
    &["new", "wrap", "wrapf", "withmessage", "withmessagef"];

/// Go's errors packages, as code imports them.
pub(super) const ERRORS_PACKAGES: &[&str] = &["errors", "xerrors", "pkgerrors", "goerrors"];

/// Rust's macros that make or raise an error with a message.
pub(super) const EXCEPTION_MACROS: &[&str] = &[
    "panic",
    "bail",
    "anyhow",
    "ensure",
    "eyre",
    "format_err",
    "unreachable",
    "unimplemented",
    "todo",
];

/// The words that raise what follows them, on its line, with no parentheses.
pub(super) const PARENLESS_RAISE_WORDS: &[&str] = &["raise", "fail"];

/// The words that throw or raise the call after them.
pub(super) const THROW_WORDS: &[&str] = &["throw", "raise"];

/// The word that makes the call after it a constructor.
pub(super) const NEW_WORDS: &[&str] = &["new"];

/// The words that end a call written with no parentheses, outside any bracket.
pub(super) const PARENLESS_CALL_ENDS: &[&str] = &[
    "if", "unless", "while", "until", "rescue", "and", "or", "do",
];

/// OpenTelemetry Go's attribute constructors: attribute.String("key", value).
pub(super) const ATTRIBUTE_RECEIVERS: &[&str] = &["attribute", "semconv", "tag"];

/// A metric's recorders, lower case: read only on a receiver named as a metric.
pub(super) const METRIC_METHODS: &[&str] = &[
    "add",
    "record",
    "inc",
    "increment",
    "dec",
    "decrement",
    "observe",
    "set",
    "with",
    "histogram",
    "gauge",
    "distribution",
    "timing",
    "count",
    "mark",
];

/// A metric's labels, whatever the receiver is called: Prometheus's.
pub(super) const METRIC_LABEL_METHODS: &[&str] = &["labels", "withlabelvalues"];

/// What makes a metric's instrument, by the call's last part, lower case.
pub(super) const METRIC_INSTRUMENT_MAKERS: &[&str] = &[
    "createcounter",
    "createupdowncounter",
    "createhistogram",
    "creategauge",
    "createobservablecounter",
    "createobservableupdowncounter",
    "createobservablegauge",
    "create_counter",
    "create_up_down_counter",
    "create_histogram",
    "create_gauge",
    "create_observable_counter",
    "create_observable_up_down_counter",
    "create_observable_gauge",
    "int64counter",
    "int64updowncounter",
    "int64histogram",
    "int64gauge",
    "float64counter",
    "float64updowncounter",
    "float64histogram",
    "float64gauge",
    "counterbuilder",
    "updowncounterbuilder",
    "histogrambuilder",
    "gaugebuilder",
    "newcounter",
    "newcountervec",
    "newgauge",
    "newgaugevec",
    "newhistogram",
    "newhistogramvec",
    "newsummary",
    "newsummaryvec",
    // Prometheus's classes: Counter("orders_total", ...), new client.Counter({...}).
    "counter",
    "gauge",
    "histogram",
    "summary",
];

/// What a metric's receiver ends with, lower case.
pub(super) const METRIC_RECEIVER_ENDINGS: &[&str] = &[
    "counter",
    "histogram",
    "gauge",
    "meter",
    "metric",
    "metrics",
    "statsd",
    "summary",
    "timer",
    "recorder",
    "instrument",
];

/// The calls that send a prompt to an AI provider, by their last part, lower case.
pub(super) const AI_FUNCTIONS: &[&str] = &[
    "generatetext",
    "streamtext",
    "generateobject",
    "streamobject",
    "generate_content",
    "generatecontent",
    "generate_content_async",
    "invoke_model",
    "invokemodel",
    "invokemodelcommand",
    "conversecommand",
    "converse",
    "createchatcompletion",
    "createcompletion",
];

/// The receivers of `create` that send a prompt: OpenAI's and Anthropic's clients.
pub(super) const AI_CREATE_RECEIVERS: &[&str] = &[
    "completions",
    "messages",
    "responses",
    "chatcompletion",
    "completion",
];

/// A chain's or a model's methods that send it a prompt, on a receiver named as one.
pub(super) const AI_INVOKE_METHODS: &[&str] = &[
    "invoke", "ainvoke", "stream", "astream", "predict", "apredict", "chat", "complete", "generate",
];

pub(super) const AI_INVOKE_RECEIVERS: &[&str] = &[
    "llm",
    "model",
    "chain",
    "chat",
    "agent",
    "chatmodel",
    "chat_model",
    "llmchain",
    "llm_chain",
    "openai",
    "anthropic",
    "ollama",
    "gemini",
    "mistral",
    "cohere",
    "claude",
    "gpt",
];

/// A session recorder or a product analytics SDK, by the last part of the receiver it is called
/// on, lower case.
pub(super) const SESSION_RECEIVERS: &[&str] = &[
    "oneuptimereplay",
    "recorder",
    "sessionrecorder",
    "session_recorder",
    "replayrecorder",
    "replay",
    "sessionreplay",
    "session_replay",
    "logrocket",
    "fs",
    "fullstory",
    "posthog",
    "datadogrum",
    "dd_rum",
    "tracker",
    "openreplay",
    "hotjar",
    "smartlook",
    "mixpanel",
    "amplitude",
    "heap",
];

/// OneUptime's own session recorder among them, the one SDK whose sessions keep tags.
pub(super) const ONEUPTIME_SESSION_RECEIVERS: &[&str] = &[
    "oneuptimereplay",
    "recorder",
    "sessionrecorder",
    "session_recorder",
    "replayrecorder",
    "replay",
    "sessionreplay",
    "session_replay",
];

/// What gives a recorded session its tags, lower case.
pub(super) const SESSION_TAG_METHODS: &[&str] = &["settags", "addtag"];

/// What tells a session's SDK who its user is, lower case.
pub(super) const SESSION_IDENTITY_METHODS: &[&str] =
    &["identify", "setuser", "setuserid", "setidentity", "alias"];

/// What adds to a session's user, under a key: its traits, properties and metadata.
pub(super) const SESSION_PROPERTY_METHODS: &[&str] = &[
    "setuservars",
    "setuserproperty",
    "setuserproperties",
    "setpersonproperties",
    "adduserproperties",
    "setmetadata",
];

/// A user's profile, on an SDK's `people`: Mixpanel's `mixpanel.people.set({...})`.
pub(super) const SESSION_PEOPLE_METHODS: &[&str] = &["set", "set_once", "setonce"];

/// What a session SDK's call tells a recorded session (`SessionCallKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCallKind {
    Identity,
    UserDetail,
    Tags,
}

/// `SESSION_COMMAND_FUNCTIONS`: a session SDK called as a function with its command first, by
/// the call's last part, lower case, and the commands of it that say who the session's user is.
pub(super) fn session_command_kind(
    function: &str,
    command: &str,
) -> Option<Option<SessionCallKind>> {
    let kind = match function {
        "fs" | "fullstory" => match command {
            "setidentity" => Some(SessionCallKind::Identity),
            "setproperties" => Some(SessionCallKind::UserDetail),
            _ => None,
        },
        "hj" | "smartlook" => (command == "identify").then_some(SessionCallKind::Identity),
        _ => return None,
    };
    Some(kind)
}

/// OneUptime's command queue, by the last part of what `push` is called on, lower case.
pub(super) const SESSION_QUEUES: &[&str] = &["oneuptimereplayqueue"];

/// `SESSION_QUEUE_COMMANDS`: the queue's commands that tell a recorded session something.
pub(super) fn session_queue_command(command: &str) -> Option<SessionCallKind> {
    match command {
        "identify" => Some(SessionCallKind::Identity),
        "settags" | "addtag" => Some(SessionCallKind::Tags),
        _ => None,
    }
}

/// The keys a session's user object holds its identity under: the rest are its traits.
pub(super) const SESSION_IDENTITY_KEYS: &[&str] = &[
    "id",
    "uid",
    "userid",
    "user_id",
    "userref",
    "user_ref",
    "distinctid",
    "distinct_id",
    "identity",
];

/// Where a RUM application's sessions keep what a session is told of its user.
pub const SESSION_LABEL_LOCATION: &str = "sessions.identifiedUserLabel";
pub const SESSION_TRAITS_LOCATION_PREFIX: &str = "sessions.identifiedUserTraits.";

/// And its tags, each under its key (`RUM_SESSION_TAGS_PREFIX`).
pub const SESSION_TAGS_LOCATION_PREFIX: &str = "sessions.tags.";
/// A tag whose key the code does not spell out is the session's tags as a whole.
pub const SESSION_TAGS_LOCATION: &str = "sessions.tags";

/// The words of a function's name that say it changes a value into one that is no longer it.
pub(super) const TRANSFORM_WORDS: &[&str] = &[
    "hash",
    "hashed",
    "sha",
    "sha1",
    "sha256",
    "sha512",
    "md5",
    "hmac",
    "digest",
    "redact",
    "redacted",
    "mask",
    "masked",
    "scrub",
    "scrubbed",
    "sanitize",
    "sanitise",
    "sanitized",
    "anonymize",
    "anonymise",
    "anonymized",
    "pseudonymize",
    "pseudonymise",
    "obfuscate",
    "obfuscated",
    "encrypt",
    "encrypted",
    "tokenize",
    "tokenise",
    "truncate",
    "len",
    "length",
    "count",
    "size",
    "bool",
    "boolean",
    "isset",
    "empty",
    "exists",
    "typeof",
];

/// The names of a function that writes a whole object out.
pub(super) const SERIALIZER_CALLS: &[&str] = &[
    "json.stringify",
    "json.dumps",
    "util.inspect",
    "inspect",
    "vars",
    "asdict",
    "dataclasses.asdict",
    "dict",
    "jsonify",
    "json.marshal",
    "serialize",
];

/// Methods that write their receiver out whole: user.toJSON().
pub(super) const SERIALIZER_METHODS: &[&str] = &[
    "tojson",
    "to_json",
    "to_dict",
    "todict",
    "model_dump",
    "dict",
    "serialize",
    "as_json",
    "attributes",
    "inspect",
];

/// The keys a log call wraps its fields in, which are no part of where they land.
pub(super) const WRAPPER_KEYS: &[&str] = &[
    "extra",
    "fields",
    "attributes",
    "attrs",
    "labels",
    "tags",
    "meta",
    "metadata",
    "context",
    "data",
    "properties",
    "props",
];

/// A value's last word that says it is plainly another thing than the data its key names.
pub(super) const OTHER_THING_VALUE_WORDS: &[&str] = &[
    "id", "ids", "uuid", "guid", "count", "length", "len", "size", "status", "state", "type",
    "kind", "enabled", "exists", "present", "verified", "valid", "domain", "provider", "source",
    "format", "hash", "digest", "masked", "redacted", "total", "at",
];

/// A whole request body, as a framework names it, lower case.
pub(super) const REQUEST_BODIES: &[&str] = &[
    "req.body",
    "request.body",
    "ctx.request.body",
    "ctx.req.body",
    "context.request.body",
    "event.body",
    "request.json",
    "request.get_json",
    "request.data",
    "request.post",
    "request.form",
    "request.values",
    "request.all",
    "request.input",
    "request.raw_post_data",
    "request.params",
    "req.rawbody",
    "request.rawbody",
];

/// A request's headers, whose authorization header and cookies are secrets.
pub(super) const REQUEST_HEADERS: &[&str] = &[
    "req.headers",
    "request.headers",
    "ctx.headers",
    "ctx.request.headers",
    "ctx.req.headers",
    "context.request.headers",
    "event.headers",
    "request.meta",
    "request.header",
    "req.header",
];

pub(super) const REQUEST_COOKIES: &[&str] = &[
    "req.cookies",
    "request.cookies",
    "ctx.cookies",
    "ctx.request.cookies",
    "event.cookies",
];

/// A record of a person, by its name, written whole.
pub(super) const PERSON_RECORDS: &[&str] = &[
    "currentuser",
    "current_user",
    "req.user",
    "request.user",
    "ctx.state.user",
    "ctx.user",
    "customer",
    "patient",
    "cardholder",
    "employee",
    "applicant",
];

/// A record of a person only where it is written out whole on purpose.
pub(super) const PERSON_RECORDS_WHEN_WRITTEN_WHOLE: &[&str] = &[
    "user",
    "account",
    "profile",
    "person",
    "member",
    "contact",
    "subscriber",
];

/// What a whole object written is (`WholeObjectKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WholeObjectKind {
    Body,
    Headers,
    Cookies,
    Record,
}

/// One thing a call is handed, as the rules read it (`WrittenValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenValue {
    /// The key it is written under, as written ("user.email"), its path included.
    pub key: Option<String>,
    /// The name chain of the value ("user.email"), when it is one.
    pub chain: Option<String>,
    /// Which line of the read lines it is on.
    pub line: usize,
    /// Interpolated into a string: the log's message, the prompt's text.
    pub is_in_string: bool,
    pub whole: Option<WholeObjectKind>,
}

/// A call to a sink, found on a line (`SinkCall`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkCall {
    pub sink: SensitiveDataSink,
    /// Its name as written, its parts joined by ".": "logger.info".
    pub name: String,
    pub line: usize,
    /// Just after its "(", where its arguments start.
    pub column: usize,
    pub is_parenless: bool,
    /// An exception's: what an error tracker or a span is handed to report one.
    pub is_error_report: bool,
    /// A recorded session's: the call says who the session's user is.
    pub is_identity: Option<bool>,
    /// A recorded session's tags.
    pub is_tags: bool,
}

/// A sink a call writes to (`ReadSink`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadSink {
    pub sink: SensitiveDataSink,
    pub is_error_report: bool,
    pub is_identity: Option<bool>,
    pub is_tags: bool,
}

impl ReadSink {
    pub(super) const fn plain(sink: SensitiveDataSink) -> Self {
        Self {
            sink,
            is_error_report: false,
            is_identity: None,
            is_tags: false,
        }
    }
}

pub(super) fn to_lower(text: &str) -> String {
    text.to_lowercase()
}

/// `wordsOfName`: the words of a name, as a person reads it - "redactPii" is redact, pii.
pub(super) fn words_of_name(name: &str) -> Vec<String> {
    SensitiveNameMatcher::words_of(last_part_of(name))
}

/// `isTransformCall`.
pub fn is_transform_call(name: &str) -> bool {
    words_of_name(name)
        .iter()
        .any(|word| TRANSFORM_WORDS.contains(&word.as_str()))
}

pub(super) fn is_serializer_call(name: &str) -> bool {
    let lower = to_lower(name);
    SERIALIZER_CALLS.contains(&lower.as_str())
        || SERIALIZER_CALLS.contains(&last_part_of(&lower))
        || lower.ends_with(".stringify")
}

/// `withoutLeadingUnderscores`: _logger is logger.
pub(super) fn without_leading_underscores(name: &str) -> &str {
    name.trim_start_matches('_')
}

/// `instrumentKeyOf`: a name as an instrument's is looked up - its last part, lower case, `_`
/// left off.
pub(super) fn instrument_key_of(name: &str) -> String {
    without_leading_underscores(&to_lower(last_part_of(name))).to_string()
}

/// `isMetricReceiver`: one named as one, or a name the file makes an instrument of.
pub(super) fn is_metric_receiver(receiver: &str, instruments: Option<&HashSet<String>>) -> bool {
    if instruments.is_some_and(|instruments| instruments.contains(&instrument_key_of(receiver))) {
        return true;
    }
    let last = to_lower(last_part_of(receiver));
    METRIC_RECEIVER_ENDINGS
        .iter()
        .any(|ending| last.ends_with(ending))
}

/// `isInstrumentMaker`: whether a call's name makes a metric's instrument - Prometheus's classes
/// by their capital.
pub(super) fn is_instrument_maker(name: &str) -> bool {
    let last = last_part_of(name);
    let lower = to_lower(last);
    if !METRIC_INSTRUMENT_MAKERS.contains(&lower.as_str()) {
        return false;
    }
    if ["counter", "gauge", "histogram", "summary"].contains(&lower.as_str()) {
        return last.as_bytes().first().is_some_and(u8::is_ascii_uppercase);
    }
    true
}

pub(super) fn is_punct(token: Option<&CodeToken>, text: &str) -> bool {
    token.is_some_and(|token| token.is_punct(text))
}

pub(super) fn is_word(token: Option<&CodeToken>, words: &[&str]) -> bool {
    token.is_some_and(|token| {
        token.kind == CodeTokenKind::Name && words.contains(&token.text.as_str())
    })
}

/// `findMetricInstruments`: the names a file assigns a metric's instrument to, as
/// [`instrument_key_of`] reads them. Read from every line the change shows.
pub fn find_metric_instruments(lines: &[JsString], language: CodeLanguage) -> HashSet<String> {
    let mut instruments = HashSet::new();
    let last_line = lines.len().min(MAX_LINES_READ);
    // Line by line: an assignment is on one, and each read stays that line's length.
    for line in 0..last_line {
        if !lines[line].as_js().includes("=") {
            continue;
        }
        let tokens = tokenize(TokenizeInput {
            lines,
            language,
            line,
            column: 0,
            last_line: line,
            until_closed: false,
        })
        .tokens;
        for index in 1..tokens.len() {
            if !tokens[index].is_punct("=") {
                continue;
            }
            // Go's ":=" is ":" then "=".
            let Some(mut target_at) = (if tokens[index - 1].is_punct(":") {
                index.checked_sub(2)
            } else {
                Some(index - 1)
            }) else {
                continue;
            };
            // Go's `placed, err := meter.Int64Counter(...)`: the instrument is the first.
            while target_at >= 2
                && tokens[target_at - 1].is_punct(",")
                && tokens[target_at - 2].kind == CodeTokenKind::Name
            {
                target_at -= 2;
            }
            let Some(target) = tokens
                .get(target_at)
                .filter(|target| target.kind == CodeTokenKind::Name)
            else {
                continue;
            };
            let at = if is_word(tokens.get(index + 1), NEW_WORDS) {
                index + 2
            } else {
                index + 1
            };
            let maker = tokens.get(at);
            let after = tokens.get(at + 1);
            if let Some(maker) = maker.filter(|maker| maker.kind == CodeTokenKind::Name) {
                if (is_punct(after, "(") || is_punct(after, "<"))
                    && is_instrument_maker(&maker.text)
                {
                    instruments.insert(instrument_key_of(&target.text));
                }
            }
        }
    }
    instruments
}

pub(super) fn is_log_receiver(receiver: &str) -> bool {
    let last = to_lower(last_part_of(receiver));
    let last = without_leading_underscores(&last);
    LOG_RECEIVERS.contains(&last) || last.ends_with("logger")
}

/// `receiverParts`: a receiver's parts as a tracker is looked for in them.
pub(super) fn receiver_parts(receiver: &str) -> Vec<String> {
    receiver
        .split('.')
        .map(|part| without_leading_underscores(&to_lower(part)).to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

pub(super) fn is_error_tracker_receiver(receiver: &str) -> bool {
    receiver_parts(receiver)
        .iter()
        .any(|part| ERROR_TRACKER_RECEIVERS.contains(&part.as_str()))
}

pub(super) fn is_error_scope_receiver(receiver: &str) -> bool {
    receiver_parts(receiver)
        .last()
        .is_some_and(|last| ERROR_SCOPE_RECEIVERS.contains(&last.as_str()))
}

/// `isTraceReceiver`: a tracer or a span, which a user is set on for the trace.
pub(super) fn is_trace_receiver(receiver: &str) -> bool {
    let last = to_lower(last_part_of(receiver));
    let last = without_leading_underscores(&last);
    last.ends_with("tracer") || last.ends_with("span")
}

/// `isExceptionClassName`: a class of error, by its name - a capital first, and Error or
/// Exception last.
pub fn is_exception_class_name(name: &str) -> bool {
    let last = last_part_of(name);
    last.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && (last.ends_with("Error") || last.ends_with("Exception"))
}

/// What [`read_sink`] reads of a call.
#[derive(Debug, Clone, Copy, Default)]
pub struct SinkQuery<'a> {
    pub name: &'a str,
    /// The call's receiver, when the name holds none (`).add(`): the call before.
    pub receiver: Option<&'a str>,
    pub is_macro: bool,
    pub is_constructor: bool,
    /// Thrown or raised where it is made.
    pub is_thrown: bool,
    /// The names the file makes a metric's instrument of.
    pub instruments: Option<&'a HashSet<String>>,
}

/// `getSink`: what a call writes to, none for a call that writes to no telemetry.
pub fn get_sink(query: SinkQuery<'_>) -> Option<SensitiveDataSink> {
    read_sink(query).map(|read| read.sink)
}

/// `readExceptionSink`: an exception a call makes or reports, by its name and what it is called
/// on - or none for one that is no exception's.
pub(super) fn read_exception_sink(
    method: &str,
    receiver: &str,
    is_constructor: bool,
    is_thrown: bool,
    name: &str,
) -> Option<ReadSink> {
    let thrown = ReadSink::plain(SensitiveDataSink::Exception);
    let reported = ReadSink {
        is_error_report: true,
        ..thrown
    };
    // Made, thrown or raised: `new Error(...)`, `throw createError(...)`.
    if is_thrown || (is_constructor && is_exception_class_name(name)) {
        return Some(thrown);
    }
    if is_constructor {
        return None;
    }
    if !receiver.is_empty() {
        if is_error_tracker_receiver(receiver) && is_error_tracker_method(method) {
            return Some(reported);
        }
        if is_error_scope_receiver(receiver)
            && (ERROR_SCOPE_METHODS.contains(&method) || ERROR_REPORT_METHODS.contains(&method))
        {
            return Some(reported);
        }
        // Go: fmt.Errorf, status.Errorf, errors.New, pkgerrors.Wrapf.
        if ERROR_FORMAT_METHODS.contains(&method) {
            return Some(thrown);
        }
        if ERRORS_PACKAGE_METHODS.contains(&method)
            && ERRORS_PACKAGES.contains(&to_lower(receiver).as_str())
        {
            return Some(thrown);
        }
    } else {
        if BARE_ERROR_SCOPE_FUNCTIONS.contains(&method) || ERROR_REPORT_METHODS.contains(&method) {
            return Some(reported);
        }
        if BARE_EXCEPTION_FUNCTIONS.contains(&method) {
            return Some(thrown);
        }
    }
    ERROR_REPORT_METHODS.contains(&method).then_some(reported)
}

/// `sessionSinkOf`: what a session call tells a recorded session, as a sink.
pub(super) fn session_sink_of(kind: SessionCallKind) -> ReadSink {
    ReadSink {
        sink: SensitiveDataSink::Session,
        is_error_report: false,
        is_identity: Some(kind == SessionCallKind::Identity),
        is_tags: kind == SessionCallKind::Tags,
    }
}

/// `readSessionSink`: a recorded session's identity a call gives, by its method and what it is
/// called on, or the tags OneUptime's recorder is given - none for a call that is no session's.
pub(super) fn read_session_sink(method: &str, receiver: &str) -> Option<ReadSink> {
    let parts = if receiver.is_empty() {
        Vec::new()
    } else {
        receiver_parts(receiver)
    };
    let last = parts.last()?.as_str();
    let session = |is_identity: bool| {
        session_sink_of(if is_identity {
            SessionCallKind::Identity
        } else {
            SessionCallKind::UserDetail
        })
    };
    // OneUptime's recorder's tags, which only its sessions keep.
    if ONEUPTIME_SESSION_RECEIVERS.contains(&last) && SESSION_TAG_METHODS.contains(&method) {
        return Some(session_sink_of(SessionCallKind::Tags));
    }
    if SESSION_RECEIVERS.contains(&last) {
        if SESSION_IDENTITY_METHODS.contains(&method) {
            return Some(session(true));
        }
        return SESSION_PROPERTY_METHODS
            .contains(&method)
            .then(|| session(false));
    }
    let before = parts.len().checked_sub(2).map(|at| parts[at].as_str());
    (last == "people"
        && before.is_some_and(|before| SESSION_RECEIVERS.contains(&before))
        && SESSION_PEOPLE_METHODS.contains(&method))
    .then(|| session(false))
}

/// `readSink`: what a call writes to, and how.
pub fn read_sink(query: SinkQuery<'_>) -> Option<ReadSink> {
    let method = to_lower(last_part_of(query.name));
    let method = method.as_str();
    let receiver = query.receiver.unwrap_or_else(|| receiver_of(query.name));
    if query.is_macro {
        if LOG_MACROS.contains(&method) {
            return Some(ReadSink::plain(SensitiveDataSink::Log));
        }
        return EXCEPTION_MACROS
            .contains(&method)
            .then(|| ReadSink::plain(SensitiveDataSink::Exception));
    }
    if query.is_constructor && AI_FUNCTIONS.contains(&method) {
        return Some(ReadSink::plain(SensitiveDataSink::AiPrompt));
    }
    if !query.is_constructor
        && !query.is_thrown
        && LOG_METHODS.contains(&method)
        && !receiver.is_empty()
        && is_log_receiver(receiver)
    {
        return Some(ReadSink::plain(SensitiveDataSink::Log));
    }
    let exception = read_exception_sink(
        method,
        receiver,
        query.is_constructor,
        query.is_thrown,
        query.name,
    );
    if exception.is_some() || query.is_constructor {
        return exception;
    }
    // A session's user: a tracer's `setUser` stays a span's, below.
    if let Some(session) = read_session_sink(method, receiver) {
        return Some(session);
    }
    let receiver_last = to_lower(last_part_of(receiver));
    let is_span = SPAN_METHODS.contains(&method)
        || (SPAN_USER_METHODS.contains(&method)
            && !receiver.is_empty()
            && is_trace_receiver(receiver))
        || (!receiver.is_empty() && ATTRIBUTE_RECEIVERS.contains(&receiver_last.as_str()));
    if is_span {
        return Some(ReadSink::plain(SensitiveDataSink::Span));
    }
    if METRIC_LABEL_METHODS.contains(&method)
        || (METRIC_METHODS.contains(&method)
            && !receiver.is_empty()
            && is_metric_receiver(receiver, query.instruments))
    {
        return Some(ReadSink::plain(SensitiveDataSink::Metric));
    }
    let is_prompt = AI_FUNCTIONS.contains(&method)
        || (method == "create"
            && !receiver.is_empty()
            && AI_CREATE_RECEIVERS.contains(&receiver_last.as_str()))
        || (AI_INVOKE_METHODS.contains(&method)
            && !receiver.is_empty()
            && AI_INVOKE_RECEIVERS.contains(&without_leading_underscores(&receiver_last)));
    is_prompt.then(|| ReadSink::plain(SensitiveDataSink::AiPrompt))
}

/// `readWordsBefore`: what stands before a call's name - `new` (a constructor), and `throw` or
/// `raise` before that - read past PHP's root namespace (`throw new \RuntimeException(`).
pub(super) fn read_words_before(tokens: &[CodeToken], index: usize) -> (bool, bool) {
    let mut at = index.checked_sub(1);
    if at.is_some_and(|at| tokens[at].is_punct("\\")) {
        at = at.and_then(|at| at.checked_sub(1));
    }
    let is_constructor = is_word(at.and_then(|at| tokens.get(at)), NEW_WORDS);
    if is_constructor {
        at = at.and_then(|at| at.checked_sub(1));
    }
    (
        is_constructor,
        is_word(at.and_then(|at| tokens.get(at)), THROW_WORDS),
    )
}

/// `findSessionCommand`: a session SDK's call with its command first, read from just past its
/// "(" - FullStory's `FS('setIdentity', {...})`, Hotjar's `hj('identify', ...)` - or OneUptime's
/// queue, whose entries are arrays with the command first. Each call, read from just past its
/// command, and every entry of one push.
pub(super) fn find_session_command(
    name: &str,
    receiver: &str,
    lines: &[JsString],
    language: CodeLanguage,
    line: usize,
    column: usize,
) -> Vec<SinkCall> {
    let method = to_lower(last_part_of(name));
    let receiver_lower = to_lower(last_part_of(receiver));
    let receiver_last = without_leading_underscores(&receiver_lower);
    let is_queue = method == "push" && SESSION_QUEUES.contains(&receiver_last);
    let mut calls = Vec::new();
    let is_command_function = session_command_kind(&method, "").is_some();
    if !is_queue && !is_command_function {
        return calls;
    }
    let tokens = tokenize(TokenizeInput {
        lines,
        language,
        line,
        column,
        last_line: (line + MAX_CALL_LINES).min(lines.len().saturating_sub(1)),
        until_closed: true,
    })
    .tokens;
    let mut depth: usize = 0;
    for (index, token) in tokens.iter().enumerate() {
        // A command function's command is its first argument; a queue's, each entry's first.
        let is_at_command = if is_queue {
            depth == 1
                && index
                    .checked_sub(1)
                    .is_some_and(|before| tokens[before].is_punct("["))
        } else {
            index == 0
        };
        let kind = if !is_at_command {
            None
        } else if is_queue {
            session_queue_command(&to_lower(&token.text))
        } else {
            session_command_kind(&method, &to_lower(&token.text)).flatten()
        };
        if let (true, CodeTokenKind::String, true, Some(kind), Some(comma)) = (
            is_at_command,
            token.kind,
            token.parts.is_empty(),
            kind,
            tokens.get(index + 1).filter(|comma| comma.is_punct(",")),
        ) {
            let written = if is_queue {
                format!("{receiver}.push([\"{}\"])", token.text)
            } else {
                format!("{name}(\"{}\")", token.text)
            };
            calls.push(SinkCall {
                sink: SensitiveDataSink::Session,
                name: utf16_prefix(&written, SENSITIVE_DATA_LIMITS.max_subject_length).to_string(),
                line: comma.line,
                column: comma.column + 1,
                is_parenless: false,
                is_error_report: false,
                is_identity: Some(kind == SessionCallKind::Identity),
                is_tags: kind == SessionCallKind::Tags,
            });
        }
        // A command function has one command, its first argument.
        if !is_queue {
            return calls;
        }
        if token.kind == CodeTokenKind::Punct {
            match token.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    calls
}
