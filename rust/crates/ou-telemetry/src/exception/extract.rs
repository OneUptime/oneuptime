use super::*;
use crate::kept_times::kept_unix_nano;
use std::fmt;

// ============================================================================
// 4. Span & Log Exception Extraction (Pre-Scrub Fingerprint, Post-Scrub Storage)
// ============================================================================

/// The attribute an `exception` event declares whose problem it is in (Node's `error.class`,
/// `Types/Telemetry/ErrorClass.ts`).
pub const ERROR_CLASS_ATTRIBUTE: &str = "error.class";

/// The classes of failure that file no Issue (Node's `NON_ACTIONABLE_ERROR_CLASSES`): the
/// expected consequence of invalid input, and an intentional check doing its job, such as a
/// credential correctly refused. Every other value - `code-fault`, `infrastructure`, `unknown`,
/// one this does not know - and none at all stays an Issue, so an emitter cannot silence itself
/// by accident.
pub const NON_ACTIONABLE_ERROR_CLASSES: [&str; 2] = ["user-error", "expected-denial"];

/// Whether a declared `error.class` says the exception is no defect (Node's
/// `isNonActionableErrorClass`): only a string naming one of [`NON_ACTIONABLE_ERROR_CLASSES`].
pub fn is_non_actionable_error_class(value: Option<&str>) -> bool {
    value.is_some_and(|class| NON_ACTIONABLE_ERROR_CLASSES.contains(&class))
}

/// Whether a span event, as a span row keeps it (`name`, `attributes`), is an `exception` its
/// span files an Issue for: one whose emitter declared it no defect is not (Node's
/// `getSpanEvents`). The span's `hasException` reads the same.
pub fn is_reported_exception_event(event: &serde_json::Value) -> bool {
    event.get("name").and_then(serde_json::Value::as_str) == Some("exception")
        && !is_non_actionable_error_class(
            event
                .get("attributes")
                .and_then(|attributes| attributes.get(ERROR_CLASS_ATTRIBUTE))
                .and_then(serde_json::Value::as_str),
        )
}

/// The keys of an `exception` event that become its occurrence's own columns, the only ones its
/// attributes leave out (Node's `PROMOTED_EXCEPTION_ATTRIBUTE_KEYS`): anything else the emitter
/// attached - notably `exception.code`, an HTTP status or a SQLSTATE - is kept.
pub const PROMOTED_EXCEPTION_ATTRIBUTE_KEYS: [&str; 4] = [
    "exception.message",
    "exception.stacktrace",
    "exception.type",
    "exception.escaped",
];

/// A number as a stored attribute writes it: an integer's digits, a double as its shortest text.
pub(super) fn json_number_text(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        int.to_string()
    } else if let Some(uint) = number.as_u64() {
        uint.to_string()
    } else {
        number
            .as_f64()
            .map_or_else(|| number.to_string(), |double| double.to_string())
    }
}

/// An event attribute's value as a `Map(String, String)` keeps it, as a span's own attributes
/// are written (`AnyValue::to_attr_string`): a list as its JSON text, nothing as `""`.
pub(super) fn event_attribute_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        serde_json::Value::Number(number) => json_number_text(number),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => value.to_string(),
    }
}

/// The attributes an exception found in a span keeps (Node's `exceptionAttributes` and
/// `collectSpanExceptions`): its `exception` event's own, as the rules left them, less the keys
/// promoted to their own columns ([`PROMOTED_EXCEPTION_ATTRIBUTE_KEYS`]); the install the span's
/// resource names (#9716), which an event never holds, so a mobile app's crash-free installs
/// count the installs of its crashes as they count their sessions; and where it was found, a
/// span, billed with Traces (#6590), written over whatever the event put under the key, so only
/// the logs ingest can mark an occurrence as found in a log. None of the span's own: the span
/// keeps them.
pub(super) fn span_exception_attributes(
    event: Option<&serde_json::Map<String, serde_json::Value>>,
    span: &SpanItemV3,
) -> BTreeMap<String, String> {
    let mut attributes: BTreeMap<String, String> = event
        .into_iter()
        .flatten()
        .filter(|(key, _)| !PROMOTED_EXCEPTION_ATTRIBUTE_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), event_attribute_text(value)))
        .collect();
    with_app_installation_id(&mut attributes, &span.attributes);
    attributes.insert(
        EXCEPTION_SOURCE_ATTRIBUTE.to_string(),
        EXCEPTION_SOURCE_SPAN.to_string(),
    );
    attributes
}

/// The user an exception found in a span happened to (Node's `readExceptionUserId([event,
/// span])`): named on its event first, then on its span, then on their resources. An event's
/// value names a user as Node's `toExceptionUserId` reads one - a string, or a number as its
/// digits; a flag, a list or a map names nobody.
pub(super) fn span_exception_user_id(
    event: Option<&serde_json::Map<String, serde_json::Value>>,
    span: &SpanItemV3,
) -> String {
    let mut named = BTreeMap::new();
    for prefix in ["", "resource."] {
        for key in EXCEPTION_USER_ID_ATTRIBUTE_KEYS {
            let key = format!("{prefix}{key}");
            let text = match event.and_then(|attributes| attributes.get(&key)) {
                Some(serde_json::Value::String(text)) => text.clone(),
                Some(serde_json::Value::Number(number)) => json_number_text(number),
                _ => continue,
            };
            named.insert(key, text);
        }
    }
    read_exception_user_id(&[&named, &span.attributes])
}

/// About how many times an exception's texts are gone over to group it: by some thirty patterns,
/// each of which takes as long as thirty comparisons do.
const TIMES_TO_GROUP: usize = 30 * 30;

/// Extracts `ExceptionItemV3` rows together with their [`OccurrenceFingerprints`]
/// from span `"exception"` events (ignoring `"fault"` events, and an `exception` its emitter
/// declared no defect, [`is_reported_exception_event`]), each as it is asked for: a span may
/// have thousands, and others should have their turn between two of them.
/// `pre_scrub_events` provides the pre-scrub exception text for fingerprinting while
/// `span.events` provides the post-scrub text for storage, and populates `parsedFrames`
/// using the full 9-language [`parse_stack_trace`] parser.
pub fn extract_exceptions_with_fingerprints_from_span<'a>(
    span: &'a SpanItemV3,
    pre_scrub_events: Option<&'a [serde_json::Value]>,
    encryption_secret: &'a str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> impl Iterator<Item = (ExceptionItemV3, OccurrenceFingerprints)> + 'a {
    span.events.iter().enumerate().filter_map(move |(idx, ev)| {
        let obj = ev.as_object()?;
        // Read the event name and error.class as the event arrived, before any trace
        // scrub rule can rewrite the word "exception" or its attributes (#21755).
        let arrived_event = pre_scrub_events.and_then(|evs| evs.get(idx)).unwrap_or(ev);
        if !is_reported_exception_event(arrived_event) {
            return None;
        }
        let stored_attrs = obj.get("attributes").and_then(|v| v.as_object());
        let stored_content = ExceptionContent {
            exception_type: json_obj_str(stored_attrs, "exception.type"),
            message: json_obj_str(stored_attrs, "exception.message"),
            stack_trace: json_obj_str(stored_attrs, "exception.stacktrace"),
        };

        let arrived_content = pre_scrub_events
            .and_then(|evs| evs.get(idx))
            .and_then(|v| v.as_object())
            .and_then(|o| o.get("attributes"))
            .and_then(|v| v.as_object())
            .map(|a| ExceptionContent {
                exception_type: json_obj_str(Some(a), "exception.type"),
                message: json_obj_str(Some(a), "exception.message"),
                stack_trace: json_obj_str(Some(a), "exception.stacktrace"),
            })
            .unwrap_or_else(|| stored_content.clone());

        let bytes = arrived_content.message.len() + arrived_content.stack_trace.len();
        let (fps, parsed_frames) = read_now(TIMES_TO_GROUP, bytes, || {
            let fps = compute_occurrence_fingerprints(
                &span.project_id,
                &span.primary_entity_id,
                &arrived_content,
                Some(&stored_content),
                encryption_secret,
            );
            let parsed = if stored_content.stack_trace.is_empty() {
                Vec::new()
            } else {
                parse_stack_trace(&stored_content.stack_trace)
            };
            (fps, Some(serialize_parsed_frames(&parsed)))
        });

        let ev_nano = obj
            .get("timeUnixNano")
            .and_then(|v| v.as_str())
            .and_then(|digits| digits.parse::<u64>().ok())
            .and_then(|unix_nano| kept_unix_nano(unix_nano, now))
            .or_else(|| kept_unix_nano(span.start_time_unix_nano, now))
            .unwrap_or_else(|| now.timestamp_nanos_opt().unwrap_or(0) as u64);
        let escaped = stored_attrs
            .and_then(|a| a.get("exception.escaped"))
            .and_then(|v| v.as_bool().or_else(|| sent_values::flag(v.as_str()?)));

        let attributes = span_exception_attributes(stored_attrs, span);

        let row = ExceptionItemV3 {
            id: Uuid::now_v7().to_string(),
            created_at: format_ch_datetime(now),
            project_id: span.project_id.clone(),
            primary_entity_id: span.primary_entity_id.clone(),
            primary_entity_type: span.primary_entity_type.clone(),
            time: format_ch_datetime64(ev_nano, now),
            time_unix_nano: ev_nano,
            exception_type: non_empty_opt(&stored_content.exception_type),
            stack_trace: non_empty_opt(&stored_content.stack_trace),
            message: non_empty_opt(&stored_content.message),
            span_status_code: span.status_code,
            escaped,
            trace_id: Some(span.trace_id.clone()),
            span_id: Some(span.span_id.clone()),
            session_id: span.session_id.clone(),
            user_id: span_exception_user_id(stored_attrs, span),
            duplicate_of: String::new(),
            fingerprint: fps.primary_fingerprint.clone(),
            span_name: span.name.clone(),
            // The span's resource's, as Node read them: never a version or an environment the
            // span sets on itself.
            release: read_resource_release(&span.attributes),
            environment: read_deployment_environment(&span.attributes, "resource."),
            parsed_frames,
            attributes,
            entity_keys: span.entity_keys.clone(),
            scalar_entity_keys: span.scalar_entity_keys.clone(),
            retention_date: format_retention_date(now, retention_days),
        };
        Some((row, fps))
    })
}

/// Extracts `ExceptionItemV3` rows from span `"exception"` events (ignoring `"fault"` events).
/// `pre_scrub_events` provides the pre-scrub exception text for fingerprinting while
/// `span.events` provides the post-scrub text for storage.
pub fn extract_exceptions_from_span(
    span: &SpanItemV3,
    pre_scrub_events: Option<&[serde_json::Value]>,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Vec<ExceptionItemV3> {
    extract_exceptions_with_fingerprints_from_span(
        span,
        pre_scrub_events,
        encryption_secret,
        now,
        retention_days,
    )
    .map(|(row, _)| row)
    .collect()
}

#[derive(Debug, Clone)]
pub(super) struct ExtractedLogContent {
    pub(super) content: ExceptionContent,
    /// The report of a mobile app's fault as it was sent, when it is longer than what is kept of
    /// it: its frames are named before it is shortened.
    pub(super) whole_report: Option<Arc<str>>,
    pub(super) parsed_frames: String,
    pub(super) escaped: Option<bool>,
}

/// What is kept of a mobile app's report. A long one of an iOS app is shortened, so that it still
/// has the thread that crashed or hung and the images of its binaries, which stand at its end; any
/// other is cut off.
fn kept_report(report: &str) -> Cow<'_, str> {
    if utf16_len(report) <= MAX_STORED_STACK_TRACE_LEN {
        return Cow::Borrowed(report);
    }
    read_now(TIMES_OF_A_REPORT, report.len(), || {
        shorten_apple_report(report, MAX_STORED_STACK_TRACE_LEN)
    })
    .map_or_else(
        || truncate_utf16(report, MAX_STORED_STACK_TRACE_LEN),
        Cow::Owned,
    )
}

pub(super) fn extract_from_raw_body(body: &str) -> Option<(ExceptionContent, String)> {
    let sliced = truncate_utf16(body, MAX_LOG_BODY_PARSE_LEN);
    if !looks_like_stack_trace(&sliced) {
        return None;
    }
    let frames = parse_stack_trace_all_languages(&sliced);
    if frames.is_empty() {
        return None;
    }
    let (exception_type, message) = parse_log_error_header(&sliced);
    let content = ExceptionContent {
        exception_type,
        message: truncate_utf16(&message, MAX_EXTRACTED_MESSAGE_LEN).into_owned(),
        stack_trace: sliced.into_owned(),
    };
    let parsed_frames = serialize_parsed_frames(&frames);
    Some((content, parsed_frames))
}

/// The exception a log record holds, read with the severity the record arrived with (Node passes
/// `data.severityNumber`, before the pipelines, for every reading of a record).
pub(super) fn extract_log_content(
    log: &LogItemV3,
    severity_number: i32,
) -> Option<ExtractedLogContent> {
    let fault = detect_mobile_app_fault(&log.attributes);

    // Path A: Explicit `exception.*` attributes (always runs regardless of severity or trace/span).
    let raw_type = attr_str(&log.attributes, "exception.type");
    let raw_msg = attr_str(&log.attributes, "exception.message");
    let raw_stack = attr_str(&log.attributes, "exception.stacktrace");
    if !raw_type.is_empty() || !raw_msg.is_empty() || !raw_stack.is_empty() {
        let exception_type = if raw_type.is_empty() {
            fault
                .and_then(|f| f.kind.default_exception_type())
                .unwrap_or("")
                .to_string()
        } else {
            raw_type
        };
        // One sent without a message has none: it is grouped by its message where it has no
        // stack trace, and the record's text differs from one record to the next.
        let message = if raw_msg.is_empty() {
            let of_the_fault = fault.and_then(|f| f.kind.default_message());
            of_the_fault.unwrap_or_default().to_string()
        } else {
            raw_msg
        };
        let stack_trace = if let Some(f) = fault {
            if f.is_metrickit && !raw_stack.is_empty() {
                to_readable_metrickit_stack_trace(&raw_stack, f.kind).unwrap_or(raw_stack)
            } else {
                raw_stack
            }
        } else {
            raw_stack
        };
        let whole_report: Option<Arc<str>> = fault
            .filter(|_| utf16_len(&stack_trace) > MAX_STORED_STACK_TRACE_LEN)
            .map(|_| Arc::from(stack_trace.as_str()));
        let kept_stack = match &whole_report {
            Some(report) => kept_report(report),
            None => truncate_utf16(&stack_trace, MAX_STORED_STACK_TRACE_LEN),
        };
        let frames = if kept_stack.is_empty() {
            Vec::new()
        } else {
            parse_stack_trace(&kept_stack)
        };
        let escaped = log
            .attributes
            .get("exception.escaped")
            .and_then(|text| sent_values::flag(text))
            .or_else(|| fault.map(|_| true));
        return Some(ExtractedLogContent {
            content: ExceptionContent {
                exception_type,
                message: truncate_utf16(&message, MAX_EXTRACTED_MESSAGE_LEN).into_owned(),
                stack_trace: kept_stack.into_owned(),
            },
            whole_report,
            parsed_frames: serialize_parsed_frames(&frames),
            escaped,
        });
    }

    let body = log.body.as_deref().unwrap_or("");

    // Mobile Fault Body Fallback (runs at any severity and even when inside a span).
    if let Some(f) = fault {
        let from_body = extract_from_raw_body(body);
        match f.kind {
            MobileAppFaultKind::Anr | MobileAppFaultKind::Hang => {
                let (stack_trace, parsed_frames) = match from_body {
                    Some((c, pf)) => (c.stack_trace, pf),
                    None => (String::new(), "[]".to_string()),
                };
                return Some(ExtractedLogContent {
                    content: ExceptionContent {
                        exception_type: f.kind.default_exception_type().unwrap_or("").to_string(),
                        message: f.kind.default_message().unwrap_or("").to_string(),
                        stack_trace,
                    },
                    whole_report: None,
                    parsed_frames,
                    escaped: Some(true),
                });
            }
            MobileAppFaultKind::Crash => {
                if let Some((content, parsed_frames)) = from_body {
                    return Some(ExtractedLogContent {
                        content,
                        whole_report: None,
                        parsed_frames,
                        escaped: Some(true),
                    });
                }
                return None;
            }
        }
    }

    // Path B: Raw ERROR/FATAL log body stack-trace extraction (outside spans only).
    // Stream-inferred error severity (`oneuptime.severity.inferred = true`) is skipped
    // so unclassified stderr fallback chatter never creates false exception groups.
    let is_error_or_fatal = (17..=24).contains(&severity_number);
    if !is_error_or_fatal || is_inferred_log_severity(&log.attributes) {
        return None;
    }
    let has_trace_and_span = log.trace_id.as_deref().is_some_and(|s| !s.is_empty())
        && log.span_id.as_deref().is_some_and(|s| !s.is_empty());
    if has_trace_and_span {
        return None;
    }
    let (content, parsed_frames) = extract_from_raw_body(body)?;
    Some(ExtractedLogContent {
        content,
        whole_report: None,
        parsed_frames,
        escaped: None,
    })
}

/// What a log record's exception said: as it arrived, before the scrub rules (what it is
/// grouped by), and as the rules left it (what is stored), with whether the record is a mobile
/// app's crash, ANR or hang. [`extract_log_exception_contents`] reads it, an iOS app's stacks
/// may then be named by their dSYMs ([`symbolicate_log_exception`]), and
/// [`finish_log_exception`] makes the occurrence.
#[derive(Debug, Clone)]
pub struct LogExceptionContents {
    pub(super) arrived: ExtractedLogContent,
    pub(super) stored: ExtractedLogContent,
    /// Whether the record is a mobile app's fault (Node's `getMobileAppFaultKind` of the
    /// record's attributes as the rules and pipelines left them).
    pub is_mobile_app_fault: bool,
    /// The record's severity before the pipelines, as its occurrence keeps it (Node's
    /// `severityText` handed to `collectExceptionFromLog`).
    pub(super) severity_text: String,
    /// What the scrub rules left of its exception before #11030, when that differs from what
    /// they leave now (Node's `storedByEarlierRules`).
    pub(super) stored_by_earlier_rules: Option<ExceptionContent>,
}

/// A log record as the ingest read it for the exception it may hold (Node's
/// `collectExceptionFromLog`): as it arrived, before the scrub rules; as the rules left it,
/// before the pipelines; and as stored, after both.
#[derive(Clone, Copy)]
pub struct LogRecordReadings<'a> {
    /// The record as it arrived, before the scrub rules.
    pub arrived: &'a LogItemV3,
    /// Whether the scrub rules changed it: its body, or any of its attributes ([`scrub_changed_record`]).
    pub scrub_changed: bool,
    /// The record as stored, after the rules and the pipelines.
    pub stored: &'a LogItemV3,
    /// The project's log pipelines, which can name an exception's parts from other attributes.
    pub pipelines: &'a [CompiledPipeline<LogPipeline>],
    /// The project's scrub rules as they read before #11030, when they hold a Phone Number or SSN
    /// rule ([`crate::pipelines::with_own_phone_and_ssn_patterns`]).
    pub earlier_rules: Option<&'a [CompiledScrubRule]>,
    /// The installation's secret, which a Hash rule's tokens are keyed with.
    pub encryption_secret: &'a str,
    /// When the record is read.
    pub now: DateTime<Utc>,
}

impl fmt::Debug for LogRecordReadings<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogRecordReadings")
            .field("arrived", &self.arrived)
            .field("scrub_changed", &self.scrub_changed)
            .field("stored", &self.stored)
            .field("pipelines", &self.pipelines)
            .field("earlier_rules", &self.earlier_rules)
            .field("encryption_secret", &"[REDACTED]")
            .field("now", &self.now)
            .finish()
    }
}

/// Whether the scrub rules changed a record: its body, or any of its attributes (Node's
/// `scrubChangedRecord`), `scrubbed` read before the pipelines.
pub fn scrub_changed_record(arrived: &LogItemV3, scrubbed: &LogItemV3) -> bool {
    arrived.body != scrubbed.body || arrived.attributes != scrubbed.attributes
}

/// The exception as the rules left it before #11030 (Node's `storedByEarlierRules`): since
/// #11030 a Phone Number or SSN rule hides what Data Security finds - an international number, a
/// Social Security number set apart by dots, one in another script's digits - beside its own
/// pattern's matches. Before #10434 an exception found in a log was grouped by what the rules
/// left of it, and it is still found by that: read here as the rules left it then, from the
/// record as it arrived, through the same pipelines and the same way. Counted nowhere: only
/// read. `None` when the project has no Phone Number or SSN rule, or the rules leave the
/// exception as they do now (`stored`).
pub(super) fn stored_by_earlier_rules(
    readings: &LogRecordReadings<'_>,
    severity_number: i32,
    stored: &ExceptionContent,
) -> Option<ExceptionContent> {
    let earlier_rules = readings.earlier_rules?;
    // Its own copy, and no counts of what the rules hid.
    let mut row = readings.arrived.clone();
    let mut uncounted = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(
        &mut row,
        earlier_rules,
        readings.encryption_secret,
        readings.now,
        &mut uncounted,
    );
    if !readings.pipelines.is_empty() {
        LogPipelineService::process(&mut row, readings.pipelines);
    }
    let earlier = extract_log_content(&row, severity_number)?.content;
    (earlier != *stored).then_some(earlier)
}

/// Reads the exception a log record holds, as Node's `collectExceptionFromLog` reads it: what is
/// stored, from the record as stored (none found, none is made); and, for a record the scrub
/// rules changed, what it arrived as - the record before the rules, through the same pipelines,
/// read the same way, so it is what would be stored had no rule hidden anything (what it is
/// grouped by, #10434) - and what the rules left of it before #11030 (not for a mobile app's
/// fault, whose frames are named by its dSYMs). Every reading takes the severity the record
/// arrived with. Across all three Node paths:
/// 1. Explicit `exception.*` attributes (with ANR/Hang defaults and MetricKit JSON tree formatting)
/// 2. Mobile crash / ANR / Hang body fallback
/// 3. ERROR/FATAL raw log body stack trace (first 16 KiB, outside spans only)
pub fn read_log_exception_contents(
    readings: &LogRecordReadings<'_>,
) -> Option<LogExceptionContents> {
    let severity_number = readings.arrived.severity_number;
    let stored = extract_log_content(readings.stored, severity_number)?;
    let is_mobile_app_fault = detect_mobile_app_fault(&readings.stored.attributes).is_some();
    let mut arrived = stored.clone();
    let mut earlier = None;
    if readings.scrub_changed {
        if !is_mobile_app_fault {
            earlier = stored_by_earlier_rules(readings, severity_number, &stored.content);
        }
        let mut arrived_row = readings.arrived.clone();
        if !readings.pipelines.is_empty() {
            LogPipelineService::process(&mut arrived_row, readings.pipelines);
        }
        if let Some(found) = extract_log_content(&arrived_row, severity_number) {
            arrived = found;
        }
    }
    Some(LogExceptionContents {
        arrived,
        stored,
        is_mobile_app_fault,
        severity_text: readings.arrived.severity_text.clone(),
        stored_by_earlier_rules: earlier,
    })
}

/// Reads the exception a log record holds ([`read_log_exception_contents`]) from the record as
/// it arrived and as it is stored, for a reader with no pipelines between the two.
pub fn extract_log_exception_contents(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
) -> Option<LogExceptionContents> {
    read_log_exception_contents(&LogRecordReadings {
        arrived: pre_scrub_log,
        scrub_changed: scrub_changed_record(pre_scrub_log, post_scrub_log),
        stored: post_scrub_log,
        pipelines: &[],
        earlier_rules: None,
        encryption_secret: "",
        now: Utc::now(),
    })
}

/// An extracted exception with another stack trace - an iOS crash's, symbolicated from its
/// dSYMs - as much of it as is kept, and its frames parsed again from it (Node's
/// `LogExceptionExtractor.withStackTrace`).
pub(super) fn with_stack_trace(
    extracted: &ExtractedLogContent,
    stack_trace: &str,
) -> ExtractedLogContent {
    let kept = kept_report(stack_trace);
    let frames = parse_stack_trace(&kept);
    ExtractedLogContent {
        content: ExceptionContent {
            stack_trace: kept.into_owned(),
            ..extracted.content.clone()
        },
        whole_report: None,
        parsed_frames: serialize_parsed_frames(&frames),
        escaped: extracted.escaped,
    }
}

/// An iOS app's crash or hang with its stack trace named by its dSYMs; as it was when none
/// resolves it (Node's `OtelLogsIngestService.symbolicated`).
pub(super) async fn symbolicated(
    source: &Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
    exception: ExtractedLogContent,
) -> ExtractedLogContent {
    let whole = exception.whole_report.as_deref();
    let report = whole.unwrap_or(&exception.content.stack_trace);
    if report.is_empty() {
        return exception;
    }
    match symbolicate_stack_trace(Arc::clone(source), project_id, report).await {
        Some(symbolicated) => with_stack_trace(&exception, &symbolicated),
        None => exception,
    }
}

/// An iOS app's crash or hang (#9922): each frame whose binary has an uploaded dSYM named by its
/// function before it is grouped, so it reads "CartViewController.checkout()" and groups by
/// function across releases. One that is longer than what is kept of it is named whole, by the
/// binary images at its end, and shortened after that. A stack no dSYM resolves is kept as it was
/// sent. The stack it arrived with is named too, once more only when a rule changed it. Anything
/// but a mobile app's fault is left as it is.
pub async fn symbolicate_log_exception(
    contents: LogExceptionContents,
    source: Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
) -> LogExceptionContents {
    if !contents.is_mobile_app_fault {
        return contents;
    }
    let LogExceptionContents {
        arrived,
        stored: found,
        is_mobile_app_fault,
        severity_text,
        stored_by_earlier_rules,
    } = contents;
    let stored = symbolicated(&source, project_id, found.clone()).await;
    let is_unchanged = arrived.content.stack_trace == found.content.stack_trace
        && arrived.whole_report == found.whole_report;
    let arrived = if is_unchanged {
        ExtractedLogContent {
            content: ExceptionContent {
                stack_trace: stored.content.stack_trace.clone(),
                ..arrived.content
            },
            whole_report: None,
            parsed_frames: stored.parsed_frames.clone(),
            escaped: arrived.escaped,
        }
    } else {
        symbolicated(&source, project_id, arrived).await
    };
    LogExceptionContents {
        arrived,
        stored,
        is_mobile_app_fault,
        severity_text,
        stored_by_earlier_rules,
    }
}

/// Extracts an `ExceptionItemV3`, its [`OccurrenceFingerprints`], and any stored-only
/// fingerprints (used for `splitFromTelemetryExceptionId` detection when scrubbing
/// changed log content) from a log record across all three Node paths:
/// 1. Explicit `exception.*` attributes (with ANR/Hang defaults and MetricKit JSON tree formatting)
/// 2. Mobile crash / ANR / Hang body fallback
/// 3. ERROR/FATAL raw log body stack trace (first 16 KiB, outside spans only)
///
/// **Fingerprinted PRE-scrub, stored POST-scrub.** An iOS app's stacks are left as they were
/// sent: [`extract_log_exception_contents`], [`symbolicate_log_exception`] and
/// [`finish_log_exception`] name them by their dSYMs first.
pub fn extract_exception_from_log_with_stored(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Option<(ExceptionItemV3, OccurrenceFingerprints, Vec<String>)> {
    let contents = extract_log_exception_contents(pre_scrub_log, post_scrub_log)?;
    Some(finish_log_exception(
        contents,
        post_scrub_log,
        encryption_secret,
        now,
        retention_days,
    ))
}

/// The occurrence a log record's exception makes: grouped by what it said as it arrived, stored
/// as the rules left it, with its [`OccurrenceFingerprints`] and the fingerprints of its stored
/// text alone.
pub fn finish_log_exception(
    contents: LogExceptionContents,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> (ExceptionItemV3, OccurrenceFingerprints, Vec<String>) {
    let LogExceptionContents {
        arrived,
        stored,
        severity_text,
        stored_by_earlier_rules,
        ..
    } = contents;
    let arrived = arrived.content;
    let stored_content = stored.content;
    let parsed_frames = stored.parsed_frames;
    let escaped = stored.escaped;

    // Grouped by the exception as it arrived, stored as the rules left it; found by what the
    // rules left of it now and before #11030 too, as an exception found in a log was grouped
    // before #10434 (Node's `getOccurrenceFingerprints`, `findsGroupsOfStoredText`).
    let bytes = arrived.message.len() + arrived.stack_trace.len();
    let (fps, stored_only) = read_now(TIMES_TO_GROUP, bytes, || {
        compute_log_occurrence_fingerprints(
            &post_scrub_log.project_id,
            &post_scrub_log.primary_entity_id,
            &arrived,
            &stored_content,
            stored_by_earlier_rules.as_ref(),
            encryption_secret,
        )
    });

    let attributes = log_exception_attributes(post_scrub_log, &severity_text, &stored_content);

    let row = ExceptionItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(now),
        project_id: post_scrub_log.project_id.clone(),
        primary_entity_id: post_scrub_log.primary_entity_id.clone(),
        primary_entity_type: post_scrub_log.primary_entity_type.clone(),
        time: post_scrub_log.time.clone(),
        time_unix_nano: post_scrub_log.time_unix_nano,
        exception_type: non_empty_opt(&stored_content.exception_type),
        stack_trace: non_empty_opt(&stored_content.stack_trace),
        message: non_empty_opt(&stored_content.message),
        span_status_code: None,
        escaped,
        trace_id: post_scrub_log.trace_id.clone(),
        span_id: post_scrub_log.span_id.clone(),
        session_id: post_scrub_log.session_id.clone(),
        // The user the record names, read here because the row's attributes keep none of the
        // record's.
        user_id: read_exception_user_id(&[&post_scrub_log.attributes]),
        duplicate_of: String::new(),
        fingerprint: fps.primary_fingerprint.clone(),
        span_name: None,
        release: read_resource_release(&post_scrub_log.attributes),
        environment: read_deployment_environment(&post_scrub_log.attributes, "resource."),
        parsed_frames: Some(parsed_frames),
        attributes,
        entity_keys: post_scrub_log.entity_keys.clone(),
        scalar_entity_keys: post_scrub_log.scalar_entity_keys.clone(),
        retention_date: format_retention_date(now, retention_days),
    };

    (row, fps, stored_only)
}

/// The attribute an exception found in a log keeps its record's severity in.
pub const LOG_SEVERITY_TEXT_ATTRIBUTE: &str = "log.severityText";

/// The attributes an exception found in a log record keeps (Node's `exceptionAttributes` and
/// `rowAttributes`, `OtelLogsIngestService.collectExceptionFromLog`). None of the record's own -
/// the record keeps them - but:
/// - where it was found: a log, billed with Logs beside the record (#6590);
/// - the record's severity;
/// - for a mobile app's crash, ANR or hang, the event it was reported as (`app.crash`,
///   `device.anr`, `metrickit.diagnostic.hang`), so an occurrence says which it was - a crash's
///   own exception type does not - and for an iOS hang how long it lasted, which its message,
///   the same for every hang so that they group, leaves out;
/// - for an iOS crash, which of KSCrash and MetricKit reported it (#9923);
/// - and the install it happened on, from the record's resource (#9716), so a mobile app's
///   crash-free installs count the installs of its crashes as they count their sessions.
///
/// `log` is the record as the rules and pipelines left it, `severity_text` its severity before
/// the pipelines, and `stored` its exception as stored.
pub(super) fn log_exception_attributes(
    log: &LogItemV3,
    severity_text: &str,
    stored: &ExceptionContent,
) -> BTreeMap<String, String> {
    let mut attributes = BTreeMap::from([
        (
            EXCEPTION_SOURCE_ATTRIBUTE.to_string(),
            EXCEPTION_SOURCE_LOG.to_string(),
        ),
        (
            LOG_SEVERITY_TEXT_ATTRIBUTE.to_string(),
            severity_text.to_string(),
        ),
    ]);
    if let Some(fault) = detect_mobile_app_fault(&log.attributes) {
        attributes.insert(
            LOG_EVENT_NAME_ATTRIBUTE.to_string(),
            fault.event_name.to_string(),
        );
        if fault.kind == MobileAppFaultKind::Hang {
            if let Some(duration) = log.attributes.get(METRICKIT_HANG_DURATION_ATTRIBUTE) {
                attributes.insert(
                    METRICKIT_HANG_DURATION_ATTRIBUTE.to_string(),
                    duration.clone(),
                );
            }
        }
        if let Some(signature) = log_crash_signature(log, stored) {
            attributes.insert(
                APPLE_CRASH_REPORTER_ATTRIBUTE.to_string(),
                signature.reporter.as_str().to_string(),
            );
        }
    }
    with_app_installation_id(&mut attributes, &log.attributes);
    attributes
}

/// An iOS crash's signature (#9923), from its log record as stored and its exception as stored,
/// at the time the record says it happened (Node's `AppleCrashRegister.buildSignature` of a
/// crash): none for any other record, and for a crash that cannot be paired.
pub fn log_crash_signature(
    log: &LogItemV3,
    stored: &ExceptionContent,
) -> Option<AppleCrashSignature> {
    let fault = detect_mobile_app_fault(&log.attributes)?;
    if fault.kind != MobileAppFaultKind::Crash {
        return None;
    }
    let time_ms = i64::try_from(log.time_unix_nano / 1_000_000).unwrap_or(i64::MAX);
    build_signature(
        &log.attributes,
        &stored.stack_trace,
        &stored.exception_type,
        time_ms,
    )
}

/// The second report of one iOS crash (#9923): kept under the first one's exception as evidence,
/// named as a repeat of it (`duplicateOf`, [`APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE`]), and counted
/// nowhere. Its fingerprints become the first report's, so the occurrence is filed where that
/// one is (Node's `collectExceptionFromLog` with `repeats`).
pub fn mark_crash_repeat(
    row: &mut ExceptionItemV3,
    fingerprints: &mut OccurrenceFingerprints,
    stored_only: &mut Vec<String>,
    first: &RegisteredAppleCrash,
) {
    row.duplicate_of = first.occurrence_id.clone();
    row.attributes.insert(
        APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE.to_string(),
        first.occurrence_id.clone(),
    );
    *fingerprints = first.fingerprints_of_repeat(fingerprints);
    row.fingerprint = fingerprints.primary_fingerprint.clone();
    stored_only.clear();
}

/// The keys a resource names its deployment environment under, the current convention's first:
/// OpenTelemetry renamed `deployment.environment` to `deployment.environment.name` (semantic
/// conventions 1.27), and an SDK sends one or the other (Node's
/// `DEPLOYMENT_ENVIRONMENT_ATTRIBUTE_KEYS`, `Utils/Telemetry/DeploymentEnvironment.ts`).
pub const DEPLOYMENT_ENVIRONMENT_ATTRIBUTE_KEYS: [&str; 2] =
    ["deployment.environment.name", "deployment.environment"];

/// The deployment environment a resource reports, from attributes whose keys carry `prefix`
/// (`resource.` on a stored row): the first key holding a non-blank value, trimmed, or `None`
/// (Node's `readDeploymentEnvironment`). A blank new key falls through to the old one.
pub fn read_deployment_environment(
    attributes: &BTreeMap<String, String>,
    prefix: &str,
) -> Option<String> {
    DEPLOYMENT_ENVIRONMENT_ATTRIBUTE_KEYS
        .iter()
        .find_map(|key| {
            let value = js_trim(attributes.get(&format!("{prefix}{key}"))?);
            (!value.is_empty()).then(|| value.to_string())
        })
}

/// The release an exception happened in: its resource's `service.version`, as a stored row keeps
/// it, or `None` when it names none (Node's `resourceAttributes["resource.service.version"] ||
/// ""`). A version the span or the record sets on itself is no release.
pub fn read_resource_release(attributes: &BTreeMap<String, String>) -> Option<String> {
    attributes
        .get("resource.service.version")
        .filter(|version| !version.is_empty())
        .cloned()
}

/// The attributes an occurrence names its user in, the first one it carries winning
/// (`EXCEPTION_USER_ID_ATTRIBUTE_KEYS`): the person, its older spelling, and the random id an
/// application sends when it may not name the person.
pub const EXCEPTION_USER_ID_ATTRIBUTE_KEYS: [&str; 3] =
    ["user.id", "enduser.id", "enduser.pseudo.id"];

/// The longest user id kept, in UTF-16 code units (`MAX_EXCEPTION_USER_ID_LENGTH`).
pub const MAX_EXCEPTION_USER_ID_LENGTH: usize = 256;

/// One attribute value as a user id: trimmed and cut, cut before trimming so a megabyte of text
/// is never copied whole (Node's `toExceptionUserId`).
pub(super) fn to_exception_user_id(value: &str) -> String {
    let cut = truncate_utf16(value, MAX_EXCEPTION_USER_ID_LENGTH * 2);
    truncate_utf16(js_trim(&cut), MAX_EXCEPTION_USER_ID_LENGTH).into_owned()
}

/// The user an occurrence happened to, from its attribute bags in the order given (an exception
/// event's, then its span's or log record's), as they are stored: each bag's own keys before any
/// resource attribute, so a record that names its request's user wins over the user a whole
/// process was started for. `""` when none of them names one (Node's `readExceptionUserId`).
pub fn read_exception_user_id(bags: &[&BTreeMap<String, String>]) -> String {
    for prefix in ["", "resource."] {
        for bag in bags {
            for key in EXCEPTION_USER_ID_ATTRIBUTE_KEYS {
                let Some(value) = bag.get(&format!("{prefix}{key}")) else {
                    continue;
                };
                let user_id = to_exception_user_id(value);
                if !user_id.is_empty() {
                    return user_id;
                }
            }
        }
    }
    String::new()
}

/// Extracts an `ExceptionItemV3` from a log record carrying `exception.*` attributes,
/// mobile faults (crash/ANR/hang/MetricKit), or an ERROR/FATAL log body stack trace:
/// **fingerprinted PRE-scrub, stored POST-scrub**.
#[cfg(any(test, feature = "testkit"))]
pub fn extract_exception_from_log(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Option<(ExceptionItemV3, OccurrenceFingerprints)> {
    extract_exception_from_log_with_stored(
        pre_scrub_log,
        post_scrub_log,
        encryption_secret,
        now,
        retention_days,
    )
    .map(|(row, fps, _)| (row, fps))
}

pub(super) fn attr_str(attrs: &BTreeMap<String, String>, key: &str) -> String {
    attrs.get(key).cloned().unwrap_or_default()
}

pub(super) fn json_obj_str(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> String {
    obj.and_then(|o| o.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub(super) fn non_empty_opt(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{ScalarEntityKeys, SentAttributes};

    #[test]
    fn log_record_readings_debug_redacts_encryption_secret() {
        let log = LogItemV3 {
            id: String::new(),
            created_at: String::new(),
            project_id: String::new(),
            primary_entity_id: String::new(),
            primary_entity_type: None,
            time: String::new(),
            time_unix_nano: 0,
            severity_text: String::new(),
            severity_number: 0,
            attributes: BTreeMap::new(),
            sent: SentAttributes::default(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            trace_id: None,
            span_id: None,
            session_id: String::new(),
            body: None,
            observed_time_unix_nano: None,
            dropped_attributes_count: None,
            flags: None,
            retention_date: String::new(),
        };
        let readings = LogRecordReadings {
            arrived: &log,
            scrub_changed: false,
            stored: &log,
            pipelines: &[],
            earlier_rules: None,
            encryption_secret: "super-secret-installation-key-21424",
            now: Utc::now(),
        };
        let rendered = format!("{readings:?}");
        assert!(rendered.contains("encryption_secret: \"[REDACTED]\""));
        assert!(!rendered.contains("super-secret-installation-key-21424"));
    }

    /// `#21755`: a trace scrub rule that rewrites the event name `"exception"` (e.g. a custom
    /// regex `[A-Za-z0-9]{8,}` on Fields=All) must not prevent exception extraction because
    /// the event name is checked as the event arrived before scrubbing.
    #[test]
    fn exception_is_extracted_even_when_trace_scrub_rule_rewrites_event_name() {
        let pre_scrub_events = vec![serde_json::json!({
            "name": "exception",
            "timeUnixNano": "1798452000000000000",
            "attributes": {
                "exception.type": "RangeError",
                "exception.message": "cart is too big",
                "exception.stacktrace": "RangeError: cart is too big\n    at checkout.ts:42"
            }
        })];
        let scrubbed_events = vec![serde_json::json!({
            "name": "[REDACTED]",
            "timeUnixNano": "1798452000000000000",
            "attributes": {
                "exception.type": "[REDACTED]",
                "exception.message": "cart is too big",
                "exception.stacktrace": "[REDACTED]: cart is too big\n    at [REDACTED].ts:42"
            }
        })];
        let span = SpanItemV3 {
            id: "sp-1".to_string(),
            created_at: "2026-12-28 10:00:00".to_string(),
            project_id: "proj-1".to_string(),
            primary_entity_id: "svc-1".to_string(),
            primary_entity_type: Some("OpenTelemetry".to_string()),
            start_time: "2026-12-28 10:00:00.000000000".to_string(),
            end_time: "2026-12-28 10:00:00.100000000".to_string(),
            start_time_unix_nano: 1_798_452_000_000_000_000,
            end_time_unix_nano: 1_798_452_000_100_000_000,
            duration_unix_nano: 100_000_000,
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "0123456789abcdef".to_string(),
            session_id: String::new(),
            parent_span_id: None,
            trace_state: None,
            attributes: BTreeMap::new(),
            sent: SentAttributes::default(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            events: scrubbed_events,
            links: Vec::new(),
            status_code: Some(2),
            status_message: None,
            name: Some("checkout".to_string()),
            kind: Some("SPAN_KIND_SERVER".to_string()),
            has_exception: true,
            is_root_span: true,
            is_entry_span: true,
            is_llm_span: false,
            llm_system: None,
            llm_operation: None,
            llm_request_model: None,
            llm_response_model: None,
            llm_agent_name: None,
            llm_tool_name: None,
            llm_input_tokens: 0,
            llm_output_tokens: 0,
            llm_total_tokens: 0,
            llm_cost: 0.0,
            llm_conversation_id: String::new(),
            llm_user_id: None,
            llm_user_email: None,
            llm_team: None,
            llm_call_kind: String::new(),
            llm_issues: Vec::new(),
            llm_failed_without_status: false,
            llm_user_message_preview: String::new(),
            retention_date: "2027-01-28 10:00:00".to_string(),
        };
        let extracted: Vec<_> = extract_exceptions_with_fingerprints_from_span(
            &span,
            Some(&pre_scrub_events),
            "test-secret",
            Utc::now(),
            30,
        )
        .collect();
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0].0.exception_type.as_deref(), Some("[REDACTED]"));
        assert_eq!(extracted[0].0.message.as_deref(), Some("cart is too big"));
    }
}
