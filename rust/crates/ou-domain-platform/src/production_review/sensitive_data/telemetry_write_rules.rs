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

use std::collections::HashSet;

use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakSuggestionJson, SensitiveDataLeakKind, SensitiveDataSink,
    SECRETS_IN_TELEMETRY_CHECK_ID, SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID, SENSITIVE_DATA_LIMITS,
    SENSITIVE_DATA_TO_AI_CHECK_ID,
};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::js::JsString;
use ou_database_agent::js::{js_trim, utf16_prefix};

use super::candidate::SensitiveDataCandidate;
use super::code::{
    code_language, last_part_of, receiver_of, tokenize, CodeLanguage, CodeToken, CodeTokenKind,
    TokenizeInput,
};
use super::names::{highest_sensitivity, is_any_secret, NamedDataType, SensitiveNameMatcher};
use super::patch::{
    extension_of, is_marked_not_sensitive, read_new_lines, PatchLine, PatchLineKind,
};
use super::words::describe_data_type;
use crate::data_security::risk::Sensitivity;

/// The lines of one call's arguments read, and of a prompt's.
const MAX_CALL_LINES: usize = 20;
const MAX_PROMPT_CALL_LINES: usize = 40;

/// The lines of one file read for calls.
const MAX_LINES_READ: usize = 4000;

/// The methods a log call is made with, lower case.
const LOG_METHODS: &[&str] = &[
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
const LOG_RECEIVERS: &[&str] = &[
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
const LOG_MACROS: &[&str] = &["info", "debug", "warn", "error", "trace", "event"];

/// A span's, an event's or a trace's setters, lower case.
const SPAN_METHODS: &[&str] = &[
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
const SPAN_USER_METHODS: &[&str] = &["setuser", "set_user"];

/// An error tracker, by a part of the receiver it is called on, lower case.
const ERROR_TRACKER_RECEIVERS: &[&str] = &[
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
const ERROR_SCOPE_RECEIVERS: &[&str] = &["scope", "hub", "sentryscope", "sentryhub"];

/// An error tracker's setters, which every report after them carries.
const ERROR_SCOPE_METHODS: &[&str] = &[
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
const ERROR_TRACKER_REPORTS: &[&str] = &[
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
fn is_error_tracker_method(method: &str) -> bool {
    ERROR_SCOPE_METHODS.contains(&method) || ERROR_TRACKER_REPORTS.contains(&method)
}

/// The calls that report an exception, whatever they are called on - or on nothing.
const ERROR_REPORT_METHODS: &[&str] = &[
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
const BARE_ERROR_SCOPE_FUNCTIONS: &[&str] = &[
    "set_user",
    "set_tag",
    "set_tags",
    "set_extra",
    "set_extras",
    "set_context",
];

/// Functions that stop the program with a message, called on nothing.
const BARE_EXCEPTION_FUNCTIONS: &[&str] = &["panic", "fatalerror", "abort"];

/// Go's ways to make an error with a message, by the method, on any receiver...
const ERROR_FORMAT_METHODS: &[&str] = &["errorf", "newf"];

/// ...and these on an errors package.
const ERRORS_PACKAGE_METHODS: &[&str] = &["new", "wrap", "wrapf", "withmessage", "withmessagef"];

/// Go's errors packages, as code imports them.
const ERRORS_PACKAGES: &[&str] = &["errors", "xerrors", "pkgerrors", "goerrors"];

/// Rust's macros that make or raise an error with a message.
const EXCEPTION_MACROS: &[&str] = &[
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
const PARENLESS_RAISE_WORDS: &[&str] = &["raise", "fail"];

/// The words that throw or raise the call after them.
const THROW_WORDS: &[&str] = &["throw", "raise"];

/// The word that makes the call after it a constructor.
const NEW_WORDS: &[&str] = &["new"];

/// The words that end a call written with no parentheses, outside any bracket.
const PARENLESS_CALL_ENDS: &[&str] = &[
    "if", "unless", "while", "until", "rescue", "and", "or", "do",
];

/// OpenTelemetry Go's attribute constructors: attribute.String("key", value).
const ATTRIBUTE_RECEIVERS: &[&str] = &["attribute", "semconv", "tag"];

/// A metric's recorders, lower case: read only on a receiver named as a metric.
const METRIC_METHODS: &[&str] = &[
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
const METRIC_LABEL_METHODS: &[&str] = &["labels", "withlabelvalues"];

/// What makes a metric's instrument, by the call's last part, lower case.
const METRIC_INSTRUMENT_MAKERS: &[&str] = &[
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
const METRIC_RECEIVER_ENDINGS: &[&str] = &[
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
const AI_FUNCTIONS: &[&str] = &[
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
const AI_CREATE_RECEIVERS: &[&str] = &[
    "completions",
    "messages",
    "responses",
    "chatcompletion",
    "completion",
];

/// A chain's or a model's methods that send it a prompt, on a receiver named as one.
const AI_INVOKE_METHODS: &[&str] = &[
    "invoke", "ainvoke", "stream", "astream", "predict", "apredict", "chat", "complete", "generate",
];

const AI_INVOKE_RECEIVERS: &[&str] = &[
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
const SESSION_RECEIVERS: &[&str] = &[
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
const ONEUPTIME_SESSION_RECEIVERS: &[&str] = &[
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
const SESSION_TAG_METHODS: &[&str] = &["settags", "addtag"];

/// What tells a session's SDK who its user is, lower case.
const SESSION_IDENTITY_METHODS: &[&str] =
    &["identify", "setuser", "setuserid", "setidentity", "alias"];

/// What adds to a session's user, under a key: its traits, properties and metadata.
const SESSION_PROPERTY_METHODS: &[&str] = &[
    "setuservars",
    "setuserproperty",
    "setuserproperties",
    "setpersonproperties",
    "adduserproperties",
    "setmetadata",
];

/// A user's profile, on an SDK's `people`: Mixpanel's `mixpanel.people.set({...})`.
const SESSION_PEOPLE_METHODS: &[&str] = &["set", "set_once", "setonce"];

/// What a session SDK's call tells a recorded session (`SessionCallKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCallKind {
    Identity,
    UserDetail,
    Tags,
}

/// `SESSION_COMMAND_FUNCTIONS`: a session SDK called as a function with its command first, by
/// the call's last part, lower case, and the commands of it that say who the session's user is.
fn session_command_kind(function: &str, command: &str) -> Option<Option<SessionCallKind>> {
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
const SESSION_QUEUES: &[&str] = &["oneuptimereplayqueue"];

/// `SESSION_QUEUE_COMMANDS`: the queue's commands that tell a recorded session something.
fn session_queue_command(command: &str) -> Option<SessionCallKind> {
    match command {
        "identify" => Some(SessionCallKind::Identity),
        "settags" | "addtag" => Some(SessionCallKind::Tags),
        _ => None,
    }
}

/// The keys a session's user object holds its identity under: the rest are its traits.
const SESSION_IDENTITY_KEYS: &[&str] = &[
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
const TRANSFORM_WORDS: &[&str] = &[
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
const SERIALIZER_CALLS: &[&str] = &[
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
const SERIALIZER_METHODS: &[&str] = &[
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
const WRAPPER_KEYS: &[&str] = &[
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
const OTHER_THING_VALUE_WORDS: &[&str] = &[
    "id", "ids", "uuid", "guid", "count", "length", "len", "size", "status", "state", "type",
    "kind", "enabled", "exists", "present", "verified", "valid", "domain", "provider", "source",
    "format", "hash", "digest", "masked", "redacted", "total", "at",
];

/// A whole request body, as a framework names it, lower case.
const REQUEST_BODIES: &[&str] = &[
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
const REQUEST_HEADERS: &[&str] = &[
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

const REQUEST_COOKIES: &[&str] = &[
    "req.cookies",
    "request.cookies",
    "ctx.cookies",
    "ctx.request.cookies",
    "event.cookies",
];

/// A record of a person, by its name, written whole.
const PERSON_RECORDS: &[&str] = &[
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
const PERSON_RECORDS_WHEN_WRITTEN_WHOLE: &[&str] = &[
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
    const fn plain(sink: SensitiveDataSink) -> Self {
        Self {
            sink,
            is_error_report: false,
            is_identity: None,
            is_tags: false,
        }
    }
}

fn to_lower(text: &str) -> String {
    text.to_lowercase()
}

/// `wordsOfName`: the words of a name, as a person reads it - "redactPii" is redact, pii.
fn words_of_name(name: &str) -> Vec<String> {
    SensitiveNameMatcher::words_of(last_part_of(name))
}

/// `isTransformCall`.
pub fn is_transform_call(name: &str) -> bool {
    words_of_name(name)
        .iter()
        .any(|word| TRANSFORM_WORDS.contains(&word.as_str()))
}

fn is_serializer_call(name: &str) -> bool {
    let lower = to_lower(name);
    SERIALIZER_CALLS.contains(&lower.as_str())
        || SERIALIZER_CALLS.contains(&last_part_of(&lower))
        || lower.ends_with(".stringify")
}

/// `withoutLeadingUnderscores`: _logger is logger.
fn without_leading_underscores(name: &str) -> &str {
    name.trim_start_matches('_')
}

/// `instrumentKeyOf`: a name as an instrument's is looked up - its last part, lower case, `_`
/// left off.
fn instrument_key_of(name: &str) -> String {
    without_leading_underscores(&to_lower(last_part_of(name))).to_string()
}

/// `isMetricReceiver`: one named as one, or a name the file makes an instrument of.
fn is_metric_receiver(receiver: &str, instruments: Option<&HashSet<String>>) -> bool {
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
fn is_instrument_maker(name: &str) -> bool {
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

fn is_punct(token: Option<&CodeToken>, text: &str) -> bool {
    token.is_some_and(|token| token.is_punct(text))
}

fn is_word(token: Option<&CodeToken>, words: &[&str]) -> bool {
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

fn is_log_receiver(receiver: &str) -> bool {
    let last = to_lower(last_part_of(receiver));
    let last = without_leading_underscores(&last);
    LOG_RECEIVERS.contains(&last) || last.ends_with("logger")
}

/// `receiverParts`: a receiver's parts as a tracker is looked for in them.
fn receiver_parts(receiver: &str) -> Vec<String> {
    receiver
        .split('.')
        .map(|part| without_leading_underscores(&to_lower(part)).to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

fn is_error_tracker_receiver(receiver: &str) -> bool {
    receiver_parts(receiver)
        .iter()
        .any(|part| ERROR_TRACKER_RECEIVERS.contains(&part.as_str()))
}

fn is_error_scope_receiver(receiver: &str) -> bool {
    receiver_parts(receiver)
        .last()
        .is_some_and(|last| ERROR_SCOPE_RECEIVERS.contains(&last.as_str()))
}

/// `isTraceReceiver`: a tracer or a span, which a user is set on for the trace.
fn is_trace_receiver(receiver: &str) -> bool {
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
fn read_exception_sink(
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
fn session_sink_of(kind: SessionCallKind) -> ReadSink {
    ReadSink {
        sink: SensitiveDataSink::Session,
        is_error_report: false,
        is_identity: Some(kind == SessionCallKind::Identity),
        is_tags: kind == SessionCallKind::Tags,
    }
}

/// `readSessionSink`: a recorded session's identity a call gives, by its method and what it is
/// called on, or the tags OneUptime's recorder is given - none for a call that is no session's.
fn read_session_sink(method: &str, receiver: &str) -> Option<ReadSink> {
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
fn read_words_before(tokens: &[CodeToken], index: usize) -> (bool, bool) {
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
fn find_session_command(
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

/// What [`find_sink_calls`] reads.
#[derive(Debug, Clone, Copy)]
pub struct SinkCallsInput<'a> {
    pub lines: &'a [JsString],
    pub line: usize,
    pub language: CodeLanguage,
    pub is_ruby: bool,
    /// Elixir raises with no parentheses as Ruby does.
    pub is_elixir: bool,
    /// The names the file makes a metric's instrument of.
    pub instruments: Option<&'a HashSet<String>>,
}

/// `findSinkCalls`: the calls to a sink on one line, read from its tokens - a name followed by
/// "(" (or Rust's "!(", or `new Name(`), a chained call's method after the call before it, and
/// in Ruby a log call with no parentheses, and in Ruby and Elixir an exception raised with none.
pub fn find_sink_calls(input: SinkCallsInput<'_>) -> Vec<SinkCall> {
    let mut calls = Vec::new();
    let tokens = tokenize(TokenizeInput {
        lines: input.lines,
        language: input.language,
        line: input.line,
        column: 0,
        last_line: input.line,
        until_closed: false,
    })
    .tokens;
    // The name of the call each open "(" is, to name a chained call's receiver.
    let mut open_calls: Vec<String> = Vec::new();
    let mut last_closed_call = String::new();
    // A "(" that is no call's - a group - and the first name in it.
    let mut open_groups: Vec<String> = Vec::new();
    let mut last_closed_group = String::new();
    for (index, token) in tokens.iter().enumerate() {
        let before = index.checked_sub(1).and_then(|at| tokens.get(at));
        if token.kind == CodeTokenKind::Punct {
            if token.text == "(" {
                open_calls.push(
                    before
                        .filter(|before| before.kind == CodeTokenKind::Name)
                        .map(|before| before.text.clone())
                        .unwrap_or_default(),
                );
                open_groups.push(String::new());
            } else if token.text == ")" {
                last_closed_call = open_calls.pop().unwrap_or_default();
                last_closed_group = open_groups.pop().unwrap_or_default();
            }
            continue;
        }
        if token.kind != CodeTokenKind::Name {
            continue;
        }
        if open_calls.last().is_some_and(String::is_empty)
            && open_groups.last().is_some_and(String::is_empty)
        {
            if let Some(group) = open_groups.last_mut() {
                *group = token.text.clone();
            }
        }
        let next = tokens.get(index + 1);
        let after_next = tokens.get(index + 2);
        let is_chained = is_punct(before, ".")
            && is_punct(index.checked_sub(2).and_then(|at| tokens.get(at)), ")");
        let (is_constructor, is_thrown) = read_words_before(&tokens, index);
        let (open, is_macro) = if is_punct(next, "(") {
            (next, false)
        } else if is_punct(next, "!") && is_punct(after_next, "(") {
            (after_next, true)
        } else {
            (None, false)
        };
        if let Some(open) = open {
            let read = read_sink(SinkQuery {
                name: &token.text,
                receiver: is_chained.then_some(last_closed_call.as_str()),
                is_macro,
                is_constructor,
                is_thrown,
                instruments: input.instruments,
            });
            if let Some(read) = read {
                calls.push(SinkCall {
                    sink: read.sink,
                    name: if is_chained {
                        format!("{last_closed_call}.{}", token.text)
                    } else {
                        token.text.clone()
                    },
                    line: input.line,
                    column: open.column + 1,
                    is_parenless: false,
                    is_error_report: read.is_error_report,
                    is_identity: read.is_identity,
                    is_tags: read.is_tags,
                });
                continue;
            }
            // A session SDK's command, or OneUptime's queue's each.
            if !is_macro && !is_constructor {
                let receiver = if is_chained {
                    if last_closed_call.is_empty() {
                        last_closed_group.as_str()
                    } else {
                        last_closed_call.as_str()
                    }
                } else {
                    receiver_of(&token.text)
                };
                calls.extend(find_session_command(
                    &token.text,
                    receiver,
                    input.lines,
                    input.language,
                    input.line,
                    open.column + 1,
                ));
            }
            continue;
        }
        let Some(next) = next.filter(|next| {
            next.line == token.line
                && matches!(next.kind, CodeTokenKind::String | CodeTokenKind::Name)
        }) else {
            continue;
        };
        // Ruby's and Elixir's `raise ArgumentError, "bad #{email}"`, with no parentheses.
        if (input.is_ruby || input.is_elixir)
            && PARENLESS_RAISE_WORDS.contains(&token.text.as_str())
            && (input.is_ruby || token.text == "raise")
            && !is_punct(before, ".")
        {
            // Named as it is written: `raise ArgumentError`, or `raise` alone before a message.
            calls.push(SinkCall {
                sink: SensitiveDataSink::Exception,
                name: if next.kind == CodeTokenKind::Name {
                    format!("{} {}", token.text, next.text)
                } else {
                    token.text.clone()
                },
                line: input.line,
                column: next.column,
                is_parenless: true,
                is_error_report: false,
                is_identity: None,
                is_tags: false,
            });
            continue;
        }
        // Ruby's `logger.info "signup #{email}"`, with no parentheses.
        if input.is_ruby
            && get_sink(SinkQuery {
                name: &token.text,
                ..SinkQuery::default()
            }) == Some(SensitiveDataSink::Log)
        {
            calls.push(SinkCall {
                sink: SensitiveDataSink::Log,
                name: token.text.clone(),
                line: input.line,
                column: next.column,
                is_parenless: true,
                is_error_report: false,
                is_identity: None,
                is_tags: false,
            });
        }
    }
    calls
}

#[derive(Debug, Clone)]
struct Frame {
    bracket: &'static str,
    /// What is in it is changed before it is written (hash(...)).
    is_transformed: bool,
    /// What is in it is written whole (JSON.stringify(...)).
    is_serialized: bool,
    /// The key what comes next is written under, until a ",".
    pending_key: Option<String>,
    /// The key this bracket itself is written under: its entries' path.
    path: Option<String>,
}

fn join_key(path: Option<&str>, key: &str) -> String {
    match path {
        Some(path) if !path.is_empty() && !WRAPPER_KEYS.contains(&to_lower(path).as_str()) => {
            format!("{path}.{key}")
        }
        _ => key.to_string(),
    }
}

/// `isKeyLike`: a key as a person writes one - no spaces, not too long, made of name characters.
fn is_key_like(text: &str) -> bool {
    let length = JsString::from(text).as_js().len();
    length > 0
        && length <= 100
        && text
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_.-:".contains(character))
}

/// Names that are literals, in the languages services are written in.
const LITERAL_NAMES: &[&str] = &[
    "null",
    "undefined",
    "none",
    "nil",
    "true",
    "false",
    "nan",
    "this",
    "self",
];

/// The tokens that, after a value, say it is only asked about.
const QUESTION_AFTER: &[&str] = &["?", "==", "!=", "===", "!==", "<", ">", "<=", ">="];

/// `asGetterValue`: a getter's name, as the value it gets - getEmail is email.
fn as_getter_value(name: &str) -> Option<String> {
    let last = last_part_of(name);
    let bytes = last.as_bytes();
    if !(last.starts_with("get") || last.starts_with("Get"))
        || bytes.len() <= 3
        || !bytes[3].is_ascii_uppercase()
    {
        return None;
    }
    let value = format!("{}{}", last[3..4].to_lowercase(), &last[4..]);
    let receiver = receiver_of(name);
    Some(if receiver.is_empty() {
        value
    } else {
        format!("{receiver}.{value}")
    })
}

/// What [`read_written_values`] reads.
#[derive(Debug, Clone, Copy)]
pub struct WrittenValuesInput<'a> {
    pub tokens: &'a [CodeToken],
    pub sink_name: &'a str,
    pub extension: &'a str,
    /// A log call's first argument, when it is a string, is its message - never a key.
    pub is_first_string_message: bool,
}

struct Walk {
    values: Vec<WrittenValue>,
    is_ruby: bool,
    is_first_string_message: bool,
}

impl Walk {
    fn walk(&mut self, tokens: &[CodeToken], root: Frame, is_in_string: bool) {
        let mut frames: Vec<Frame> = vec![root];
        let mut index = 0;
        while index < tokens.len() {
            let token = &tokens[index];
            let top = frames.len() - 1;
            let next = tokens.get(index + 1);
            let before = index.checked_sub(1).and_then(|at| tokens.get(at));
            if token.kind == CodeTokenKind::Punct {
                match token.text.as_str() {
                    opening @ ("(" | "[" | "{") => {
                        let call_name = if opening == "(" {
                            before
                                .filter(|before| before.kind == CodeTokenKind::Name)
                                .map_or("", |before| before.text.as_str())
                        } else {
                            ""
                        };
                        let frame = &frames[top];
                        let path = if opening == "(" {
                            frame.path.clone()
                        } else {
                            match &frame.pending_key {
                                Some(key) => Some(join_key(frame.path.as_deref(), key)),
                                None => frame.path.clone(),
                            }
                        };
                        frames.push(Frame {
                            bracket: match opening {
                                "(" => "(",
                                "[" => "[",
                                _ => "{",
                            },
                            is_transformed: frame.is_transformed
                                || (!call_name.is_empty() && is_transform_call(call_name)),
                            is_serialized: !call_name.is_empty() && is_serializer_call(call_name),
                            pending_key: None,
                            path,
                        });
                    }
                    ")" | "]" | "}" if frames.len() > 1 => {
                        frames.pop();
                    }
                    "," => frames[top].pending_key = None,
                    _ => {}
                }
                index += 1;
                continue;
            }
            if token.kind == CodeTokenKind::String {
                // A key: "email": value, 'email' => $email, "email" = value.
                if is_punct(next, ":")
                    || is_punct(next, "=>")
                    || (is_punct(next, "=") && frames[top].bracket != "(")
                {
                    frames[top].pending_key = Some(token.text.clone());
                    index += 2;
                    continue;
                }
                // A key and its value as a call's two arguments: setAttribute("user.email", email).
                let is_message = self.is_first_string_message
                    && frames.len() == 1
                    && !is_in_string
                    && index == 0;
                if is_punct(next, ",")
                    && frames[top].bracket == "("
                    && !is_message
                    && is_key_like(&token.text)
                {
                    frames[top].pending_key = Some(token.text.clone());
                    index += 2;
                    continue;
                }
                if !frames[top].is_transformed {
                    for part in &token.parts {
                        let root = Frame {
                            bracket: "(",
                            is_transformed: false,
                            is_serialized: false,
                            pending_key: frames[top].pending_key.clone(),
                            path: frames[top].path.clone(),
                        };
                        self.walk(part, root, true);
                    }
                }
                index += 1;
                continue;
            }
            if token.kind != CodeTokenKind::Name {
                index += 1;
                continue;
            }
            // A key: email: value, email=value (Python, Rust's tracing), :email => value.
            if (is_punct(next, ":") && (frames[top].bracket == "{" || self.is_ruby))
                || is_punct(next, "=>")
                || (is_punct(next, "=") && frames[top].bracket == "(")
            {
                frames[top].pending_key = Some(token.text.clone());
                index += 2;
                continue;
            }
            // A literal is no value of the data: { email: null } names a field.
            if frames[top].is_transformed || LITERAL_NAMES.contains(&to_lower(&token.text).as_str())
            {
                index += 1;
                continue;
            }
            // A call: its arguments are read as the walk goes on; a getter is its value.
            let mut chain = token.text.clone();
            if is_punct(next, "(") {
                let getter = as_getter_value(&token.text);
                let is_empty_call = is_punct(tokens.get(index + 2), ")");
                let method = to_lower(last_part_of(&token.text));
                if is_empty_call && SERIALIZER_METHODS.contains(&method.as_str()) {
                    // user.toJSON(): the receiver, written whole - when it is a person's record.
                    let receiver = receiver_of(&token.text);
                    let whole = if receiver.is_empty() {
                        None
                    } else {
                        whole_kind_of(receiver, true, self.is_ruby)
                    };
                    if let Some(whole) = whole {
                        let frame = &frames[top];
                        self.values.push(WrittenValue {
                            key: frame
                                .pending_key
                                .as_deref()
                                .map(|key| join_key(frame.path.as_deref(), key)),
                            chain: Some(receiver.to_string()),
                            line: token.line,
                            is_in_string,
                            whole: Some(whole),
                        });
                    }
                    index += 3;
                    continue;
                }
                match getter.filter(|_| is_empty_call) {
                    Some(getter) => {
                        chain = getter;
                        index += 2;
                    }
                    None => {
                        index += 1;
                        continue;
                    }
                }
            }
            // Only asked about: !!email, email === undefined, email ? a : b.
            let after = tokens.get(index + 1);
            if is_punct(before, "!")
                || after.is_some_and(|after| {
                    after.kind == CodeTokenKind::Punct
                        && QUESTION_AFTER.contains(&after.text.as_str())
                })
                || before.is_some_and(|before| {
                    before.kind == CodeTokenKind::Name
                        && (before.text == "typeof" || before.text == "not")
                })
            {
                index += 1;
                continue;
            }
            let is_spread = is_punct(before, "...") || is_punct(before, "**");
            let frame = &frames[top];
            // A shorthand property: { email } is { email: email }.
            let is_shorthand = frame.bracket == "{"
                && frame.pending_key.is_none()
                && (is_punct(before, "{") || is_punct(before, ","))
                && (is_punct(after, ",") || is_punct(after, "}"));
            let key = if is_shorthand {
                Some(join_key(frame.path.as_deref(), &token.text))
            } else {
                frame
                    .pending_key
                    .as_deref()
                    .map(|key| join_key(frame.path.as_deref(), key))
            };
            let whole = whole_kind_of(&chain, is_spread || frame.is_serialized, self.is_ruby);
            self.values.push(WrittenValue {
                key,
                chain: Some(chain),
                line: token.line,
                is_in_string,
                whole,
            });
            index += 1;
        }
    }
}

/// `readWrittenValues`: what one call is handed, read from its argument tokens - each value with
/// the key it goes in under, what its strings interpolate, and what is written whole.
pub fn read_written_values(input: WrittenValuesInput<'_>) -> Vec<WrittenValue> {
    let mut walk = Walk {
        values: Vec::new(),
        is_ruby: input.extension == "rb",
        is_first_string_message: input.is_first_string_message,
    };
    let root = Frame {
        bracket: "(",
        is_transformed: false,
        is_serialized: false,
        pending_key: None,
        path: None,
    };
    walk.walk(input.tokens, root, false);
    let _ = input.sink_name;
    walk.values
}

/// `wholeKindOf`: what a value is when it is written whole - a request's body, headers or
/// cookies, or a record of a person.
pub fn whole_kind_of(
    chain: &str,
    is_written_whole: bool,
    is_ruby: bool,
) -> Option<WholeObjectKind> {
    let lower = to_lower(chain);
    let lower = lower.as_str();
    if REQUEST_HEADERS.contains(&lower) {
        return Some(WholeObjectKind::Headers);
    }
    if REQUEST_COOKIES.contains(&lower) {
        return Some(WholeObjectKind::Cookies);
    }
    if REQUEST_BODIES.contains(&lower) || (is_ruby && lower == "params") {
        return Some(WholeObjectKind::Body);
    }
    if PERSON_RECORDS.contains(&lower)
        || (is_written_whole && PERSON_RECORDS_WHEN_WRITTEN_WHOLE.contains(&lower))
    {
        return Some(WholeObjectKind::Record);
    }
    None
}

/// `typesOfWhole`: the kinds of data a whole object is known to carry.
fn types_of_whole(kind: WholeObjectKind) -> Vec<NamedDataType> {
    let id = match kind {
        WholeObjectKind::Headers => "authorization-header",
        WholeObjectKind::Cookies => "generic-secret",
        WholeObjectKind::Body | WholeObjectKind::Record => return Vec::new(),
    };
    built_in_data_type(id)
        .map(|info| NamedDataType {
            id: info.id.to_string(),
            name: info.name.to_string(),
            sensitivity: Sensitivity::parse(info.sensitivity).unwrap_or_default(),
            category: Some(info.category.to_string()),
        })
        .into_iter()
        .collect()
}

fn whole_sensitivity(kind: WholeObjectKind) -> Sensitivity {
    match kind {
        WholeObjectKind::Headers | WholeObjectKind::Cookies => Sensitivity::Restricted,
        WholeObjectKind::Body | WholeObjectKind::Record => Sensitivity::Confidential,
    }
}

fn check_id_of(sink: SensitiveDataSink, types: &[NamedDataType]) -> &'static str {
    if sink == SensitiveDataSink::AiPrompt {
        return SENSITIVE_DATA_TO_AI_CHECK_ID;
    }
    if is_any_secret(types) {
        SECRETS_IN_TELEMETRY_CHECK_ID
    } else {
        SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID
    }
}

/// `SINK_WORDS`.
fn sink_words(sink: SensitiveDataSink) -> &'static str {
    match sink {
        SensitiveDataSink::Log => "Writes {{what}} to a log",
        SensitiveDataSink::Span => "Writes {{what}} to a span",
        SensitiveDataSink::Metric => "Puts {{what}} in a metric label",
        SensitiveDataSink::AiPrompt => "Sends {{what}} to an AI provider",
        SensitiveDataSink::Exception => "Writes {{what}} to an exception",
        SensitiveDataSink::Session => "Identifies a recorded session by {{what}}",
    }
}

/// `isSessionLabel`: a value a session's call is handed is who its user is - handed on its own,
/// or under the key an identity is - or one of the user's traits, under its key. A tag is never
/// who the user is, whatever its key.
fn is_session_label(call: &SinkCall, value: &WrittenValue) -> bool {
    if call.is_tags {
        return false;
    }
    value.key.as_deref().is_none_or(|key| {
        key.is_empty() || SESSION_IDENTITY_KEYS.contains(&to_lower(last_part_of(key)).as_str())
    })
}

/// Why a session's tag is a point of its own (`SESSION_TAGS_WHY`): who reads it.
pub const SESSION_TAGS_WHY: &str =
    "A session's tags are stored as sent, and everyone who can list sessions reads them.";

/// `sinkWordsOf`: how a point's sentence says where its value goes.
fn sink_words_of(call: &SinkCall, value: &WrittenValue) -> &'static str {
    let has_key = value.key.as_deref().is_some_and(|key| !key.is_empty());
    match call.sink {
        SensitiveDataSink::Session if call.is_tags => {
            "Writes {{what}} to a recorded session's tags"
        }
        SensitiveDataSink::Session if is_session_label(call, value) => {
            sink_words(SensitiveDataSink::Session)
        }
        SensitiveDataSink::Session => "Writes {{what}} to a recorded session's user",
        SensitiveDataSink::Exception if call.is_error_report => {
            "Writes {{what}} to an error report"
        }
        SensitiveDataSink::Exception if value.is_in_string || !has_key => {
            "Writes {{what}} to an exception's message"
        }
        sink => sink_words(sink),
    }
}

/// `locationOf`: where production would keep what a call writes, as a telemetry finding names
/// it.
fn location_of(call: &SinkCall, value: &WrittenValue) -> String {
    let key = value.key.as_deref().filter(|key| !key.is_empty());
    match call.sink {
        // A tag under its key; one whose key is not spelled out, the tags whole.
        SensitiveDataSink::Session if call.is_tags => key.map_or_else(
            || SESSION_TAGS_LOCATION.to_string(),
            |key| format!("{SESSION_TAGS_LOCATION_PREFIX}{key}"),
        ),
        SensitiveDataSink::Session if is_session_label(call, value) => {
            SESSION_LABEL_LOCATION.to_string()
        }
        SensitiveDataSink::Session => format!(
            "{SESSION_TRAITS_LOCATION_PREFIX}{}",
            value.key.as_deref().unwrap_or_default()
        ),
        SensitiveDataSink::Exception => match key.filter(|_| call.is_error_report) {
            Some(key) => format!("attributes.{key}"),
            None => "message".to_string(),
        },
        _ => key.map_or_else(|| "body".to_string(), |key| format!("attributes.{key}")),
    }
}

/// `WHOLE_WORDS`.
fn whole_words(kind: WholeObjectKind) -> &'static str {
    match kind {
        WholeObjectKind::Body => "a whole request body",
        WholeObjectKind::Headers => "a request's headers",
        WholeObjectKind::Cookies => "a request's cookies",
        WholeObjectKind::Record => "a whole record of a person",
    }
}

/// `WHOLE_WHY`.
fn whole_why(kind: WholeObjectKind) -> &'static str {
    match kind {
        WholeObjectKind::Body => "A body can carry passwords, tokens and personal data.",
        WholeObjectKind::Headers => "They carry its authorization header and cookies.",
        WholeObjectKind::Cookies => "They carry its session.",
        WholeObjectKind::Record => "Every field of it is written, personal data too.",
    }
}

fn sentence_of(words: &str, what: &str, subject: &str, where_: &str) -> String {
    format!(
        "{}: `{subject}`, in `{where_}`.",
        words.replacen("{{what}}", what, 1)
    )
}

/// `withSessionTagsWhy`: a point's sentence, with who reads a session's tags after it.
fn with_session_tags_why(call: &SinkCall, text: String) -> String {
    if call.sink == SensitiveDataSink::Session && call.is_tags {
        format!("{text} {SESSION_TAGS_WHY}")
    } else {
        text
    }
}

struct FixInput<'a> {
    sink: SensitiveDataSink,
    subject: &'a str,
    is_secret: bool,
    whole: Option<WholeObjectKind>,
    helper: Option<&'a str>,
    is_error_report: bool,
    is_session_label: bool,
    is_session_tag: bool,
}

/// `fixOf`: the change that fixes a candidate, in English.
fn fix_of(input: FixInput<'_>) -> String {
    let subject = input.subject;
    if let Some(whole) = input.whole {
        return if whole == WholeObjectKind::Record {
            "Write only the fields you need, by name, and none that holds personal data."
        } else {
            "Write only the fields you need, by name, and none of its secrets."
        }
        .to_string();
    }
    if input.sink == SensitiveDataSink::AiPrompt {
        return format!("Leave `{subject}` out of the prompt, or put a placeholder in its place that the answer does not need.");
    }
    if input.is_secret {
        return format!(
            "Leave `{subject}` out: everyone who reads the telemetry could read the secret."
        );
    }
    // Masked, every user would be one: an id tells them apart.
    if input.sink == SensitiveDataSink::Session && input.is_session_label {
        return format!(
            "Identify the session by an opaque id, such as the user's id, never by `{subject}`."
        );
    }
    if let Some(helper) = input.helper {
        return format!(
            "Pass `{subject}` through `{helper}` first, as this change does elsewhere, or leave it out."
        );
    }
    if input.sink == SensitiveDataSink::Exception {
        return if input.is_error_report {
            format!("Leave `{subject}` out of the error report, or send a hash of it when you need to tell values apart.")
        } else {
            format!("Leave `{subject}` out of the exception: name the field it is about, never what it holds.")
        };
    }
    if input.sink == SensitiveDataSink::Session && input.is_session_tag {
        return format!("Leave `{subject}` out of the session's tags, or tag the session with an opaque value instead, such as an id.");
    }
    if input.sink == SensitiveDataSink::Session {
        return format!("Leave `{subject}` out of the session's user details, or send a hash of it when you need to tell users apart.");
    }
    format!("Leave `{subject}` out, or write a hash of it when you need to tell values apart.")
}

/// `findRedactionHelper`: the first function the file's changed code calls that redacts or
/// masks a value.
pub fn find_redaction_helper(lines: &[JsString], language: CodeLanguage) -> Option<String> {
    let tokens = tokenize(TokenizeInput {
        lines,
        language,
        line: 0,
        column: 0,
        last_line: lines.len().saturating_sub(1).min(MAX_LINES_READ),
        until_closed: false,
    })
    .tokens;
    tokens
        .iter()
        .enumerate()
        .find(|(index, token)| {
            token.kind == CodeTokenKind::Name
                && is_punct(tokens.get(index + 1), "(")
                && words_of_name(&token.text).iter().any(|word| {
                    [
                        "redact",
                        "mask",
                        "scrub",
                        "anonymize",
                        "anonymise",
                        "pseudonymize",
                        "pseudonymise",
                        "obfuscate",
                    ]
                    .contains(&word.as_str())
                })
                && JsString::from(token.text.as_str()).as_js().len()
                    <= SENSITIVE_DATA_LIMITS.max_subject_length
        })
        .map(|(_, token)| token.text.clone())
}

/// `withoutEntry`: a line without one entry of the object literal it holds, as the line would
/// read with that value left out - none when the entry is not one this can take out safely.
pub fn without_entry(line_text: &str, key: &str) -> Option<String> {
    let open = line_text.find('{')?;
    let close = line_text.rfind('}').filter(|close| *close > open)?;
    let inside = &line_text[open + 1..close];
    // No nested brackets or strings with commas: the entries split cleanly.
    if ["{", "}", "(", ")", "[", "]", "`"]
        .iter()
        .any(|character| inside.contains(character))
    {
        return None;
    }
    let entries: Vec<&str> = inside.split(',').collect();
    let kept: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| {
            let trimmed = js_trim(entry);
            let entry_key = trimmed.find(':').map_or(trimmed, |colon| &trimmed[..colon]);
            let entry_key: String = js_trim(entry_key)
                .chars()
                .filter(|character| *character != '"' && *character != '\'')
                .collect();
            entry_key != key
        })
        .collect();
    if kept.len() == entries.len() || kept.is_empty() {
        // Not there, or the object would be empty: a person decides what stays.
        return if kept.is_empty() {
            without_empty_object(line_text, open, close)
        } else {
            None
        };
    }
    let rebuilt = kept
        .iter()
        .map(|entry| js_trim(entry))
        .filter(|entry| !entry.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{}{{ {rebuilt} }}{}",
        &line_text[..open],
        &line_text[close + 1..]
    ))
}

/// `withoutEmptyObject`: the line with an object literal that held only the value taken out, as
/// a call's last argument - `logger.info("signup", { email });` is `logger.info("signup");`.
fn without_empty_object(line_text: &str, open: usize, close: usize) -> Option<String> {
    let before = &line_text[..open];
    let comma = before.rfind(',')?;
    if !js_trim(&before[comma + 1..]).is_empty() {
        return None;
    }
    let after = &line_text[close + 1..];
    if !after
        .trim_start_matches(ou_database_agent::js::is_js_white_space)
        .starts_with(')')
    {
        return None;
    }
    Some(format!("{}{after}", &before[..comma]))
}

/// `untilStatementModifier`: a call written with no parentheses, as far as it goes - to its
/// line's end, or to a statement modifier outside any bracket.
pub fn until_statement_modifier(tokens: Vec<CodeToken>) -> Vec<CodeToken> {
    let mut depth: usize = 0;
    let mut end = tokens.len();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == CodeTokenKind::Punct {
            match token.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
            continue;
        }
        if depth == 0
            && token.kind == CodeTokenKind::Name
            && PARENLESS_CALL_ENDS.contains(&token.text.as_str())
        {
            end = index;
            break;
        }
    }
    let mut tokens = tokens;
    tokens.truncate(end);
    tokens
}

/// What [`find_telemetry_writes`] reads.
#[derive(Debug, Clone, Copy)]
pub struct TelemetryWritesInput<'a> {
    pub path: &'a str,
    pub lines: &'a [PatchLine],
    pub matcher: &'a SensitiveNameMatcher,
}

/// `findTelemetryWrites`: the candidates of one file of code - what its added lines write to
/// telemetry that a data type's hints point at.
pub fn find_telemetry_writes(input: TelemetryWritesInput<'_>) -> Vec<SensitiveDataCandidate> {
    let extension = extension_of(input.path);
    let language = code_language(&extension);
    let mut new_lines = read_new_lines(input.lines);
    new_lines.truncate(MAX_LINES_READ);
    let mut candidates = Vec::new();
    if !new_lines
        .iter()
        .any(|line| line.kind == PatchLineKind::Added)
    {
        return candidates;
    }
    let texts: Vec<JsString> = new_lines
        .iter()
        .map(|line| JsString::from(line.text.as_str()))
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let helper = find_redaction_helper(&texts, language);
    let instruments = find_metric_instruments(&texts, language);
    for index in 0..new_lines.len() {
        // A call that starts on a line a hunk shows, added or not.
        let calls = find_sink_calls(SinkCallsInput {
            lines: &texts,
            line: index,
            language,
            is_ruby: extension == "rb",
            is_elixir: extension == "ex" || extension == "exs",
            instruments: Some(&instruments),
        });
        for call in &calls {
            let max_lines = if call.sink == SensitiveDataSink::AiPrompt {
                MAX_PROMPT_CALL_LINES
            } else {
                MAX_CALL_LINES
            };
            let read = tokenize(TokenizeInput {
                lines: &texts,
                language,
                line: call.line,
                column: call.column,
                last_line: if call.is_parenless {
                    call.line
                } else {
                    call.line + max_lines
                },
                until_closed: !call.is_parenless,
            })
            .tokens;
            let tokens = if call.is_parenless {
                until_statement_modifier(read)
            } else {
                read
            };
            let values = read_written_values(WrittenValuesInput {
                tokens: &tokens,
                sink_name: &call.name,
                extension: &extension,
                // A log's first string is its message, and so is an exception's: a tracker's is
                // its key. A session's identity is its user; a user's detail its key.
                is_first_string_message: call.sink == SensitiveDataSink::Log
                    || (call.sink == SensitiveDataSink::Exception && !call.is_error_report)
                    || (call.sink == SensitiveDataSink::Session && call.is_identity == Some(true)),
            });
            for value in values {
                let Some(line_of_value) = new_lines.get(value.line) else {
                    continue;
                };
                if line_of_value.kind != PatchLineKind::Added
                    || is_marked_not_sensitive(&new_lines, value.line)
                {
                    continue;
                }
                let Some(candidate) = to_candidate(
                    input.path,
                    call,
                    &value,
                    line_of_value,
                    input.matcher,
                    helper.as_deref(),
                ) else {
                    continue;
                };
                if seen.insert(format!(
                    "{}\u{0}{}",
                    candidate.line,
                    candidate.subject.to_lowercase()
                )) {
                    candidates.push(candidate);
                }
            }
        }
    }
    candidates
}

fn to_candidate(
    path: &str,
    call: &SinkCall,
    value: &WrittenValue,
    line: &PatchLine,
    matcher: &SensitiveNameMatcher,
    helper: Option<&str>,
) -> Option<SensitiveDataCandidate> {
    let limit = SENSITIVE_DATA_LIMITS.max_subject_length;
    let where_ = utf16_prefix(&call.name, limit).to_string();
    let base = SensitiveDataCandidate {
        sink: Some(call.sink),
        line: line.new_line,
        line_text: line.text.clone(),
        where_: Some(where_.clone()),
        ..SensitiveDataCandidate::new(SensitiveDataLeakKind::Telemetry, "", path)
    };
    if let (Some(whole), Some(chain)) = (value.whole, value.chain.as_deref()) {
        let types = types_of_whole(whole);
        let sensitivity = whole_sensitivity(whole);
        let is_secret = is_any_secret(&types);
        let subject = utf16_prefix(chain, limit).to_string();
        let text = format!(
            "{} {}",
            sentence_of(
                sink_words_of(call, value),
                whole_words(whole),
                &subject,
                &where_
            ),
            whole_why(whole)
        );
        return Some(SensitiveDataCandidate {
            check_id: check_id_of(call.sink, &types).to_string(),
            is_whole_object: true,
            sensitivity,
            is_blocking: is_secret || sensitivity == Sensitivity::Restricted,
            text: with_session_tags_why(call, text),
            fix: fix_of(FixInput {
                sink: call.sink,
                subject: &subject,
                is_secret,
                whole: Some(whole),
                helper,
                is_error_report: call.is_error_report,
                is_session_label: is_session_label(call, value),
                is_session_tag: call.is_tags,
            }),
            location: Some(location_of(call, value)),
            data_types: types,
            subject,
            ..base
        });
    }
    let key = value.key.as_deref().filter(|key| !key.is_empty());
    let key_types = key.map_or_else(Vec::new, |key| matcher.match_name(key));
    let value_name = value
        .chain
        .as_deref()
        .filter(|chain| !chain.is_empty())
        .map(last_part_of);
    let value_types = value_name.map_or_else(Vec::new, |name| matcher.match_name(name));
    if key_types.is_empty() && value_types.is_empty() {
        return None;
    }
    // A key that only names a field: its value is plainly another thing.
    if let Some(value_name) = value_name.filter(|_| value_types.is_empty()) {
        let words = SensitiveNameMatcher::words_of(value_name);
        if words
            .last()
            .is_some_and(|head| OTHER_THING_VALUE_WORDS.contains(&head.as_str()))
        {
            return None;
        }
    }
    let mut types = value_types;
    for named in key_types.iter() {
        if !types.iter().any(|known| known.id == named.id) {
            types.push(named.clone());
        }
    }
    let sensitivity = highest_sensitivity(&types);
    let is_secret = is_any_secret(&types);
    let subject = match key.filter(|_| !key_types.is_empty()) {
        Some(key) => key,
        None => value
            .chain
            .as_deref()
            .filter(|chain| !chain.is_empty())
            .or(key)
            .unwrap_or_default(),
    };
    let subject = utf16_prefix(subject, limit).to_string();
    if subject.is_empty() {
        return None;
    }
    let check_id = check_id_of(call.sink, &types);
    let shorthand_key = key.filter(|key| value.chain.as_deref() == Some(*key));
    let object_key = key.map(last_part_of).or(shorthand_key);
    let replacement = object_key
        .filter(|_| !value.is_in_string)
        .and_then(|object_key| without_entry(&line.text, object_key));
    let first = types.first()?;
    let text = sentence_of(
        sink_words_of(call, value),
        &describe_data_type(first),
        &subject,
        &where_,
    );
    Some(SensitiveDataCandidate {
        check_id: check_id.to_string(),
        sensitivity,
        is_blocking: is_secret || sensitivity == Sensitivity::Restricted,
        text: with_session_tags_why(call, text),
        fix: fix_of(FixInput {
            sink: call.sink,
            subject: &subject,
            is_secret,
            whole: None,
            helper,
            is_error_report: call.is_error_report,
            is_session_label: is_session_label(call, value),
            is_session_tag: call.is_tags,
        }),
        suggestion: replacement.map(|replacement| ProductionReviewLeakSuggestionJson {
            start_line: line.new_line,
            end_line: line.new_line,
            original: vec![line.text.clone()],
            replacement: vec![replacement],
            is_by_ai: false,
        }),
        // Under its key, an attribute; in the message itself, the log's body - or the
        // exception's message.
        location: Some(location_of(call, value)),
        data_types: types,
        subject,
        ..base
    })
}

#[cfg(test)]
mod tests;
