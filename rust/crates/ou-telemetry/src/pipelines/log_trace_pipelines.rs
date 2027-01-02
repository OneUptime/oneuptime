//! LogPipelineService and TracePipelineService processors.

use super::room_for_rules::{bytes_of_span_alone, RoomForRules, LONGEST_FOR_A_RECORD};
use super::*;
use crate::llm_calls::{newest_question_of_row, with_final_status};
use crate::unpacked::texts_bytes;

// ============================================================================
// 4. LogPipelineService (5 Processors)
// ============================================================================

/// Category rule for `CategoryProcessor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryRule {
    /// Category label written to `target_key`.
    pub name: String,
    /// Filter query selecting this category.
    pub filter_query: String,
}

/// Severity mapping entry for `SeverityRemapper`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeverityMapping {
    /// The attribute's value it matches, whatever the case of either.
    pub match_value: String,
    /// The severity it sets, read as Node reads a severity's text
    /// ([`normalize_log_severity`]): `crit` sets Error and its number, 17.
    pub severity_text: String,
}

/// All 5 `LogPipelineProcessor` variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "processorType", rename_all = "camelCase")]
pub enum LogPipelineProcessor {
    /// Copies or moves an attribute key to a new key.
    AttributeRemapper {
        /// Source attribute key.
        source_key: String,
        /// Target attribute key.
        target_key: String,
        /// Keep source key if true.
        preserve_source: bool,
        /// Overwrite existing target key if true.
        override_on_conflict: bool,
    },
    /// Remaps `severityText` and `severityNumber` from a source attribute.
    SeverityRemapper {
        /// Source attribute key.
        source_key: String,
        /// Value-to-severity mappings.
        mappings: Vec<SeverityMapping>,
    },
    /// Assigns the first matching category label to `target_key`.
    CategoryProcessor {
        /// Target attribute key.
        target_key: String,
        /// Ordered category rules.
        categories: Vec<CategoryRule>,
    },
    /// Extracts structured fields from a line using Grok macros (`%{IP:client_ip} %{INT:status}`).
    GrokParser {
        /// Source field (`"body"`, `"attributes.foo"`, or bare key).
        source: String,
        /// Grok pattern containing `%{MACRO:name}` placeholders.
        pattern: String,
        /// Optional prefix prepended to extracted attribute keys.
        target_prefix: Option<String>,
    },
    /// Parses `key=value` pairs from a field into attributes.
    KeyValueParser {
        /// Source field (defaults to `"body"`).
        source: String,
        /// Pair delimiter (defaults to whitespace).
        pair_delimiter: Option<String>,
        /// Key-value separator (defaults to `"="`).
        kv_delimiter: Option<String>,
        /// Optional prefix prepended to parsed keys.
        target_prefix: Option<String>,
        /// Overwrite an attribute the log already carries (Node's default: no,
        /// so a line cannot replace what ingest set, such as its device).
        override_on_conflict: bool,
    },
}

/// Ordered log pipeline definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPipeline {
    /// Pipeline ID.
    pub id: String,
    /// Pipeline name.
    pub name: String,
    /// Filter query (empty matches ALL logs).
    pub filter_query: String,
    /// Execution order ascending.
    pub sort_order: i32,
    /// Ordered processors.
    pub processors: Vec<LogPipelineProcessor>,
}

pub(super) const MAX_CACHED_FILTER_EXPRESSIONS: usize = 2048;

/// The longest text of a filter that is kept compiled, in bytes: a longer one is compiled for each
/// batch.
const MAX_CACHED_FILTER_LENGTH: usize = 1_000;

pub(super) type CompiledFilterCache = Mutex<HashMap<String, Arc<CompiledFilter>>>;

/// A pipeline's or a category's conditions; one without any takes every record.
pub(super) fn compiled_filter_cached(query: &str) -> Arc<CompiledFilter> {
    static CACHE: OnceLock<CompiledFilterCache> = OnceLock::new();
    if query.len() > MAX_CACHED_FILTER_LENGTH {
        return Arc::new(compile_filter(query, true));
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().get(query) {
        return Arc::clone(hit);
    }
    let compiled = Arc::new(compile_filter(query, true));
    let mut guard = cache.lock();
    if guard.len() >= MAX_CACHED_FILTER_EXPRESSIONS {
        guard.clear();
    }
    guard.insert(query.to_string(), Arc::clone(&compiled));
    compiled
}

/// A pipeline as the records of a batch go through it, with its conditions compiled.
#[derive(Debug)]
pub struct CompiledPipeline<P> {
    pipeline: P,
    filter: Arc<CompiledFilter>,
    /// What each of its processors has ready.
    ready: Vec<Ready>,
}

/// What of a processor is made ready for a batch, so that no record waits for it.
#[derive(Debug, Default)]
struct Ready {
    /// The conditions of its categories.
    filters: Vec<Arc<CompiledFilter>>,
    /// Where among its mappings the one of each value is.
    places: HashMap<String, usize>,
}

impl Ready {
    fn with_filters_of(categories: &[CategoryRule]) -> Self {
        let queries = categories.iter().map(|category| &category.filter_query);
        Self {
            filters: queries.map(|query| compiled_filter_cached(query)).collect(),
            places: HashMap::new(),
        }
    }

    /// With the places of the mappings of `values`; of those of one value, the first counts.
    fn with_places_of(values: impl ExactSizeIterator<Item = String>) -> Self {
        let mut places = HashMap::with_capacity(values.len());
        for (place, value) in values.enumerate() {
            places.entry(value).or_insert(place);
        }
        Self {
            filters: Vec::new(),
            places,
        }
    }

    /// Which of `mappings` is that of `value`.
    fn mapping_of<'a, M>(&self, mappings: &'a [M], value: &str) -> Option<&'a M> {
        mappings.get(*self.places.get(value)?)
    }
}

/// The first of a processor's categories that takes `row`.
fn category_of<'a, R: RowFieldLookup>(
    row: &R,
    categories: &'a [CategoryRule],
    filters: &[Arc<CompiledFilter>],
    room: &mut RoomForRules,
) -> Option<&'a str> {
    let mut read = categories.iter().zip(filters);
    let (category, _) = read.find(|(_, filter)| room.takes(filter, row))?;
    Some(&category.name)
}

// A line's key=value pairs (`Utils/Log/KeyValueParser.ts`) are read in `ou-network-events`, which
// the syslog normalizer of the probe and of ingest share with the Key=Value Parser processor.
pub use ou_network_events::syslog::key_value::{
    parse_key_value_pairs, resolve_key_value_parser_options, DEFAULT_KEY_VALUE_DELIMITER,
    MAX_KEY_VALUE_DELIMITER_LENGTH, MAX_KEY_VALUE_INPUT_LENGTH, MAX_KEY_VALUE_KEY_LENGTH,
    MAX_KEY_VALUE_PAIRS, MAX_KEY_VALUE_VALUE_LENGTH,
};

/// Log pipeline execution engine.
#[derive(Debug, Default)]
pub struct LogPipelineService;

impl LogPipelineService {
    /// The pipelines of a project for a batch of its logs, sorted by `sort_order` ascending.
    pub fn compile(mut pipelines: Vec<LogPipeline>) -> Vec<CompiledPipeline<LogPipeline>> {
        pipelines.sort_by_key(|p| p.sort_order);
        let compiled = pipelines.into_iter().map(|pipeline| {
            let ready = pipeline.processors.iter().map(|processor| match processor {
                LogPipelineProcessor::CategoryProcessor { categories, .. } => {
                    Ready::with_filters_of(categories)
                }
                // Whatever their case.
                LogPipelineProcessor::SeverityRemapper { mappings, .. } => {
                    Ready::with_places_of(mappings.iter().map(|m| m.match_value.to_lowercase()))
                }
                _ => Ready::default(),
            });
            CompiledPipeline {
                filter: compiled_filter_cached(&pipeline.filter_query),
                ready: ready.collect(),
                pipeline,
            }
        });
        compiled.collect()
    }

    /// Takes a log through the pipelines of its project.
    pub fn process(log: &mut LogItemV3, pipelines: &[CompiledPipeline<LogPipeline>]) {
        Self::process_within(LONGEST_FOR_A_RECORD, log, pipelines);
    }

    /// [`Self::process`], for one log alone.
    #[cfg(any(test, feature = "testkit"))]
    pub fn process_log(log: &mut LogItemV3, pipelines: &[LogPipeline]) {
        Self::process(log, &Self::compile(pipelines.to_vec()));
    }

    pub(super) fn process_within(
        longest: Duration,
        log: &mut LogItemV3,
        pipelines: &[CompiledPipeline<LogPipeline>],
    ) {
        let mut room = RoomForRules::for_up_to(longest, bytes_of_log(log));
        for compiled in pipelines {
            if !room.takes(&compiled.filter, log) {
                continue;
            }
            for (proc, ready) in compiled.pipeline.processors.iter().zip(&compiled.ready) {
                if !room.has_time() {
                    break;
                }
                Self::apply_processor(log, proc, ready, &mut room);
            }
        }
        room.say(&log.project_id);
    }

    fn apply_processor(
        log: &mut LogItemV3,
        proc: &LogPipelineProcessor,
        ready: &Ready,
        room: &mut RoomForRules,
    ) {
        match proc {
            LogPipelineProcessor::AttributeRemapper {
                source_key,
                target_key,
                preserve_source,
                override_on_conflict,
            } => remap_attribute(
                &mut log.attributes,
                source_key,
                target_key,
                *preserve_source,
                *override_on_conflict,
                room,
            ),
            LogPipelineProcessor::SeverityRemapper {
                source_key,
                mappings,
            } => {
                // The attribute's value, whatever its case (`applySeverityRemapper`).
                let Some((_, source)) = attribute_named(&log.attributes, source_key) else {
                    return;
                };
                let Some(mapping) = ready.mapping_of(mappings, &source.to_lowercase()) else {
                    return;
                };
                // A severity no log has changes nothing.
                if let Some((text, number)) = normalize_log_severity(&mapping.severity_text) {
                    log.severity_text = text.to_string();
                    log.severity_number = number;
                }
            }
            LogPipelineProcessor::CategoryProcessor {
                target_key,
                categories,
            } => {
                if let Some(name) = category_of(log, categories, &ready.filters, room) {
                    room.write(&mut log.attributes, &[target_key], name, true);
                }
            }
            LogPipelineProcessor::GrokParser {
                source,
                pattern,
                target_prefix,
            } => {
                let pattern = trim_js(pattern);
                let src_val = log.get_field(source_field(source));
                if pattern.is_empty() || src_val.is_empty() {
                    return;
                }
                let Ok(compiled) = compiled_grok_cached(pattern) else {
                    return;
                };
                let Some(extracted) = compiled.extract(&src_val) else {
                    return;
                };
                let [prefix, separator] = namespace_of(target_prefix.as_deref());
                for (name, value) in extracted {
                    room.write(
                        &mut log.attributes,
                        &[prefix, separator, &name],
                        value,
                        true,
                    );
                }
            }
            LogPipelineProcessor::KeyValueParser {
                source,
                pair_delimiter,
                kv_delimiter,
                target_prefix,
                override_on_conflict,
            } => {
                let src_val = log.get_field(source_field(source));
                if src_val.is_empty() {
                    return;
                }
                let [prefix, separator] = namespace_of(target_prefix.as_deref());
                // Each key once, with the first value the line gives it. What the log already carries
                // stays, unless told to overwrite it.
                for (name, value) in parse_key_value_pairs(
                    &src_val,
                    pair_delimiter.as_deref(),
                    kv_delimiter.as_deref(),
                ) {
                    let key = [prefix, separator, &name];
                    room.write(&mut log.attributes, &key, value, *override_on_conflict);
                }
            }
        }
    }
}

/// The field a parser reads: the body, unless it names another.
pub(super) fn source_field(source: &str) -> &str {
    match trim_js(source) {
        "" => "body",
        named => named,
    }
}

/// A parser's prefix as Node makes it a namespace (`normalizeTargetPrefix`):
/// `http` and `status` make `http.status`, while `http_` keeps its own
/// separator, as `.`, `-` and `:` do.
#[cfg(any(test, feature = "testkit"))]
pub fn normalize_target_prefix(target_prefix: Option<&str>) -> String {
    namespace_of(target_prefix).concat()
}

/// A parser's prefix, and what stands between it and a name ([`normalize_target_prefix`]).
fn namespace_of(target_prefix: Option<&str>) -> [&str; 2] {
    let prefix = trim_js(target_prefix.unwrap_or_default());
    if prefix.is_empty() || prefix.ends_with(['.', '_', '-', ':']) {
        [prefix, ""]
    } else {
        [prefix, "."]
    }
}

/// Moves an attribute, or copies it where the source is kept: nothing when the source is not there
/// or has the name already, when the target is there and is not to be overwritten, and when there is
/// no room for the target.
fn remap_attribute(
    attributes: &mut BTreeMap<String, String>,
    source_key: &str,
    target_key: &str,
    preserve_source: bool,
    override_on_conflict: bool,
    room: &mut RoomForRules,
) {
    let Some((held, value)) = attribute_named(attributes, source_key) else {
        return;
    };
    if held == target_key || (!override_on_conflict && attributes.contains_key(target_key)) {
        return;
    }
    let copied = if preserve_source { value.as_str() } else { "" };
    if !room.take(texts_bytes([target_key, copied])) {
        return;
    }
    let (held, value) = (held.clone(), value.clone());
    if !preserve_source {
        attributes.remove(&held);
    }
    attributes.insert(target_key.to_string(), value);
}

/// The words Node reads a severity's text as beside `TRACE`..`FATAL`, their
/// `2`..`4` steps and slog's offsets (`LOG_SEVERITY_NUMBER_BY_TEXT`).
pub(super) const LOG_SEVERITY_WORDS: [(&str, i32); 35] = [
    ("FINEST", 1),
    ("VERBOSE", 5),
    ("FINER", 5),
    ("FINE", 6),
    ("CONFIG", 7),
    ("INFORMATION", 9),
    ("INFORMATIONAL", 9),
    ("WARNING", 13),
    ("SEVERE", 17),
    ("DPANIC", 18),
    ("PANIC", 21),
    ("NOTICE", 10),
    ("ERR", 17),
    ("CRIT", 18),
    ("ALERT", 19),
    ("EMERG", 21),
    ("EMERGENCY", 21),
    ("CRITICAL", 21),
    ("TRC", 1),
    ("TRCE", 1),
    ("VRB", 5),
    ("DBG", 5),
    ("DBUG", 5),
    ("INF", 9),
    ("NOTE", 9),
    ("WRN", 13),
    ("EROR", 17),
    ("FAIL", 17),
    ("FTL", 21),
    ("PNC", 21),
    ("TRAC", 1),
    ("DEBU", 5),
    ("ERRO", 17),
    ("FATA", 21),
    ("PANI", 21),
];

/// The severity number Node reads an upper-cased severity text as
/// (`logSeverityNumberFromText`); 0 for none.
pub fn log_severity_number_from_text(upper: &str) -> i32 {
    if let Some((_, number)) = LOG_SEVERITY_WORDS.iter().find(|(word, _)| *word == upper) {
        return *number;
    }
    // TRACE..FATAL, and each one's 2 to 4: its second to fourth steps.
    let levels = [
        ("TRACE", 1),
        ("DEBUG", 5),
        ("INFO", 9),
        ("WARN", 13),
        ("ERROR", 17),
        ("FATAL", 21),
    ];
    for (level, first) in levels {
        for step in 0..4 {
            let word = match step {
                0 => level.to_string(),
                step => format!("{level}{}", step + 1),
            };
            if upper == word {
                return first + step;
            }
        }
    }
    // Slog's DEBUG-4..ERROR+7: the level's offset from INFO's 9.
    let offsets: [(&str, i32, &[i32]); 4] = [
        ("DEBUG", -4, &[-4, -3, -2, -1, 1, 2, 3]),
        ("INFO", 0, &[1, 2, 3]),
        ("WARN", 4, &[1, 2, 3]),
        ("ERROR", 8, &[1, 2, 3, 4, 5, 6, 7]),
    ];
    for (name, level, allowed) in offsets {
        for offset in allowed {
            let sign = if *offset > 0 { "+" } else { "" };
            if upper == format!("{name}{sign}{offset}") {
                return level + offset + 9;
            }
        }
    }
    0
}

/// A severity's text as Node's remapper reads it (`normalizeLogSeverity`):
/// its `LogSeverity` and that severity's number; none for text no log has.
pub fn normalize_log_severity(text: &str) -> Option<(&'static str, i32)> {
    let upper = trim_js(text).to_uppercase();
    if upper == "UNSPECIFIED" {
        return Some(("Unspecified", 0));
    }
    match log_severity_number_from_text(&upper) {
        1..=4 => Some(("Trace", 1)),
        5..=8 => Some(("Debug", 5)),
        9..=12 => Some(("Information", 9)),
        13..=16 => Some(("Warning", 13)),
        17..=20 => Some(("Error", 17)),
        21..=24 => Some(("Fatal", 21)),
        _ => None,
    }
}

// ============================================================================
// 5. TracePipelineService (5 Processors + EntrySpan/LLM Recompute)
// ============================================================================

/// Span name mapping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanNameMapping {
    /// Exact source value to match.
    pub match_value: String,
    /// New span name.
    pub new_name: String,
}

/// Span status mapping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanStatusMapping {
    /// Exact source attribute value to match.
    pub match_value: String,
    /// Target OTel status code (`0`, `1`, `2`).
    pub status_code: i32,
    /// Optional target status message.
    pub status_message: Option<String>,
}

/// Span kind mapping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanKindMapping {
    /// Exact source value to match.
    pub match_value: String,
    /// Target SpanKind string (`"SPAN_KIND_SERVER"`, `"SPAN_KIND_CONSUMER"`, ...).
    pub kind: String,
}

/// All 5 `TracePipelineProcessor` variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "processorType", rename_all = "camelCase")]
pub enum TracePipelineProcessor {
    /// Copies or moves an attribute key.
    AttributeRemapper {
        /// Source key.
        source_key: String,
        /// Target key.
        target_key: String,
        /// Preserve source key.
        preserve_source: bool,
        /// Overwrite target if present.
        override_on_conflict: bool,
    },
    /// Remaps span `name`.
    SpanNameRemapper {
        /// Source attribute key or `"name"`.
        source_key: String,
        /// Exact match mappings.
        mappings: Vec<SpanNameMapping>,
    },
    /// Remaps span `statusCode` / `statusMessage`.
    StatusRemapper {
        /// Source attribute key.
        source_key: String,
        /// Exact match mappings.
        mappings: Vec<SpanStatusMapping>,
    },
    /// Remaps span `kind`.
    SpanKindRemapper {
        /// Source attribute key or `"kind"`.
        source_key: String,
        /// Exact match mappings.
        mappings: Vec<SpanKindMapping>,
    },
    /// Assigns category label to `target_key`.
    CategoryProcessor {
        /// Target attribute key.
        target_key: String,
        /// Ordered category rules.
        categories: Vec<CategoryRule>,
    },
}

/// Ordered trace pipeline definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracePipeline {
    /// Pipeline ID.
    pub id: String,
    /// Pipeline name.
    pub name: String,
    /// Filter query (empty matches ALL spans).
    pub filter_query: String,
    /// Execution order ascending.
    pub sort_order: i32,
    /// Ordered processors.
    pub processors: Vec<TracePipelineProcessor>,
}

/// Trace pipeline execution engine.
#[derive(Debug, Default)]
pub struct TracePipelineService;

impl TracePipelineService {
    /// The pipelines of a project for a batch of its spans, sorted by `sort_order` ascending.
    pub fn compile(mut pipelines: Vec<TracePipeline>) -> Vec<CompiledPipeline<TracePipeline>> {
        pipelines.sort_by_key(|p| p.sort_order);
        let compiled = pipelines.into_iter().map(|pipeline| {
            let ready = pipeline.processors.iter().map(|processor| match processor {
                TracePipelineProcessor::CategoryProcessor { categories, .. } => {
                    Ready::with_filters_of(categories)
                }
                TracePipelineProcessor::SpanNameRemapper { mappings, .. } => {
                    Ready::with_places_of(mappings.iter().map(|m| m.match_value.clone()))
                }
                TracePipelineProcessor::StatusRemapper { mappings, .. } => {
                    Ready::with_places_of(mappings.iter().map(|m| m.match_value.clone()))
                }
                TracePipelineProcessor::SpanKindRemapper { mappings, .. } => {
                    Ready::with_places_of(mappings.iter().map(|m| m.match_value.clone()))
                }
                TracePipelineProcessor::AttributeRemapper { .. } => Ready::default(),
            });
            CompiledPipeline {
                filter: compiled_filter_cached(&pipeline.filter_query),
                ready: ready.collect(),
                pipeline,
            }
        });
        compiled.collect()
    }

    /// Takes a span through the pipelines of its project, then reads off it as it will be stored:
    /// whether it is an entry span, and of an AI call whether it failed and the preview of the
    /// person's question, which carries what scrub rules hid in it.
    pub fn process(
        span: &mut SpanItemV3,
        pipelines: &[CompiledPipeline<TracePipeline>],
        price_overrides: &LlmPriceOverrides,
    ) {
        Self::process_within(LONGEST_FOR_A_RECORD, span, pipelines, price_overrides);
    }

    /// [`Self::process`], for one span alone.
    #[cfg(any(test, feature = "testkit"))]
    pub fn process_span(
        span: &mut SpanItemV3,
        pipelines: &[TracePipeline],
        price_overrides: &LlmPriceOverrides,
    ) {
        Self::process(span, &Self::compile(pipelines.to_vec()), price_overrides);
    }

    pub(super) fn process_within(
        longest: Duration,
        span: &mut SpanItemV3,
        pipelines: &[CompiledPipeline<TracePipeline>],
        price_overrides: &LlmPriceOverrides,
    ) {
        let mut room = RoomForRules::for_up_to(longest, bytes_of_span_alone(span));
        for compiled in pipelines {
            if !room.takes(&compiled.filter, span) {
                continue;
            }
            for (proc, ready) in compiled.pipeline.processors.iter().zip(&compiled.ready) {
                if !room.has_time() {
                    break;
                }
                Self::apply_processor(span, proc, ready, &mut room);
            }
        }
        room.say(&span.project_id);
        // Recompute entry span after any SpanKindRemapper change.
        span.is_entry_span = compute_is_entry_span(span.is_root_span, span.kind.as_deref());
        if !span.is_llm_span {
            // A pipeline can give a span the attributes that make it an AI call.
            LlmModelPriceService::enrich_span(span, price_overrides);
        }
        if span.is_llm_span {
            span.llm_issues = with_final_status(span);
            span.llm_user_message_preview = newest_question_of_row(span);
        }
    }

    fn apply_processor(
        span: &mut SpanItemV3,
        proc: &TracePipelineProcessor,
        ready: &Ready,
        room: &mut RoomForRules,
    ) {
        match proc {
            TracePipelineProcessor::AttributeRemapper {
                source_key,
                target_key,
                preserve_source,
                override_on_conflict,
            } => remap_attribute(
                &mut span.attributes,
                source_key,
                target_key,
                *preserve_source,
                *override_on_conflict,
                room,
            ),
            TracePipelineProcessor::SpanNameRemapper {
                source_key,
                mappings,
            } => {
                // The span's name, or an attribute; nothing without one.
                let src = if source_key == "name" {
                    span.name.as_ref()
                } else {
                    attribute_named(&span.attributes, source_key).map(|(_, value)| value)
                };
                let Some(src) = src else {
                    return;
                };
                let mapping = ready.mapping_of(mappings, src);
                if let Some(name) = mapping.and_then(|m| room.copy(&m.new_name)) {
                    span.name = Some(name);
                }
            }
            TracePipelineProcessor::StatusRemapper {
                source_key,
                mappings,
            } => {
                let Some((_, src)) = attribute_named(&span.attributes, source_key) else {
                    return;
                };
                if let Some(mapping) = ready.mapping_of(mappings, src) {
                    span.status_code = Some(mapping.status_code);
                    let message = mapping.status_message.as_deref();
                    if let Some(message) = message.and_then(|message| room.copy(message)) {
                        span.status_message = Some(message);
                    }
                }
            }
            TracePipelineProcessor::SpanKindRemapper {
                source_key,
                mappings,
            } => {
                // The span's kind, or an attribute; nothing without one.
                let src = if source_key == "kind" {
                    span.kind.as_ref()
                } else {
                    attribute_named(&span.attributes, source_key).map(|(_, value)| value)
                };
                let Some(src) = src else {
                    return;
                };
                let mapping = ready.mapping_of(mappings, src);
                if let Some(kind) = mapping.and_then(|m| room.copy(&m.kind)) {
                    span.kind = Some(kind);
                }
            }
            TracePipelineProcessor::CategoryProcessor {
                target_key,
                categories,
            } => {
                if let Some(name) = category_of(span, categories, &ready.filters, room) {
                    room.write(&mut span.attributes, &[target_key], name, true);
                }
            }
        }
    }
}
