//! LogPipelineService and TracePipelineService processors.

use super::*;
use crate::llm_calls::{newest_question_of_row, with_final_status};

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
        /// Source attribute key (or `"severityText"`).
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

/// Optional type coercion declared on a Grok capture (`%{PATTERN:field:type}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrokFieldType {
    /// Keep captured text as-is.
    String,
    /// Normalize integer text (parsed as `i64`).
    Int,
    /// Normalize float text (parsed as `f64`).
    Float,
    /// Normalize boolean text (`true`/`false`).
    Boolean,
}

#[derive(Debug, Clone)]
pub(super) struct GrokCaptureSpec {
    pub(super) synthetic_group: String,
    pub(super) field_name: String,
    pub(super) field_type: GrokFieldType,
}

/// Pre-compiled Grok pattern using linear-time `regex-automata`, supporting all
/// 64 Node `GrokPatterns`, recursive macro expansion, typed captures (`:int`, `:float`,
/// `:boolean`, `:string`), duplicate field names, and special field characters (`-`, `.`, `@`).
#[derive(Debug)]
pub struct CompiledGrok {
    pub(super) regex: Regex,
    pub(super) captures: Vec<GrokCaptureSpec>,
    pub(super) group_names: Vec<String>,
}

impl CompiledGrok {
    /// Extracted field names declared by this pattern.
    pub fn group_names(&self) -> &[String] {
        &self.group_names
    }

    /// Executes this compiled Grok pattern against `input` and returns extracted
    /// `(field_name, value)` pairs.
    pub fn extract(&self, input: &str) -> Option<Vec<(String, String)>> {
        let mut caps = self.regex.create_captures();
        self.regex.captures(input, &mut caps);
        if !caps.is_match() {
            return None;
        }
        let mut out: Vec<(String, String)> = Vec::new();
        for spec in &self.captures {
            let Some(span) = caps.get_group_by_name(&spec.synthetic_group) else {
                continue;
            };
            let raw = &input[span.start..span.end];
            let coerced = match spec.field_type {
                GrokFieldType::String => raw.to_string(),
                GrokFieldType::Int => raw
                    .trim()
                    .parse::<i64>()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|_| raw.to_string()),
                GrokFieldType::Float => raw
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| raw.to_string()),
                GrokFieldType::Boolean => match raw.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => "true".to_string(),
                    "false" | "0" | "no" => "false".to_string(),
                    _ => raw.to_string(),
                },
            };
            if let Some(existing) = out.iter_mut().find(|(k, _)| k == &spec.field_name) {
                existing.1 = coerced;
            } else {
                out.push((spec.field_name.clone(), coerced));
            }
        }
        Some(out)
    }
}

pub(super) const MAX_GROK_EXPANSION_DEPTH: usize = 16;
pub(super) const MAX_CACHED_GROK_PATTERNS: usize = 2048;
pub(super) const MAX_CACHED_FILTER_EXPRESSIONS: usize = 2048;

pub(super) fn expand_grok_recursive(
    pattern: &str,
    depth: usize,
    captures: &mut Vec<GrokCaptureSpec>,
    group_names: &mut Vec<String>,
) -> Result<String, String> {
    if depth > MAX_GROK_EXPANSION_DEPTH {
        return Err("Grok pattern exceeds maximum macro nesting depth.".to_string());
    }
    let mut expanded = String::with_capacity(pattern.len().saturating_mul(2));
    let bytes = pattern.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'%' && bytes.get(i + 1) == Some(&b'{') {
            let Some(rel_end) = pattern[i + 2..].find('}') else {
                return Err("Unterminated Grok macro `%{...` (missing `}`).".to_string());
            };
            let token = &pattern[i + 2..i + 2 + rel_end];
            let mut parts = token.split(':');
            let macro_name = parts.next().unwrap_or("").trim();
            let field_name = parts.next().map(str::trim).filter(|s| !s.is_empty());
            let type_name = parts.next().map(str::trim).filter(|s| !s.is_empty());
            if parts.next().is_some() {
                return Err(format!(
                    "Invalid Grok token `%{{{token}}}`: too many `:` segments."
                ));
            }

            if let Some(fname) = field_name {
                if fname.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "Invalid Grok capture name `{fname}`: field names cannot contain whitespace."
                    ));
                }
            }

            let field_type = match type_name {
                None | Some("string") => GrokFieldType::String,
                Some("int") => GrokFieldType::Int,
                Some("float") => GrokFieldType::Float,
                Some("boolean") | Some("bool") => GrokFieldType::Boolean,
                Some(other) => {
                    return Err(format!(
                        "Unsupported Grok type coercion `{other}` in `%{{{token}}}` (expected string, int, float, or boolean)."
                    ));
                }
            };

            let raw_sub = grok_macro_pattern(macro_name)
                .ok_or_else(|| format!("Unknown Grok pattern `%{macro_name}`."))?;
            let expanded_sub = expand_grok_recursive(raw_sub, depth + 1, captures, group_names)?;

            if let Some(name) = field_name {
                let synthetic = format!("__g{}", captures.len());
                expanded.push_str(&format!("(?P<{synthetic}>{expanded_sub})"));
                captures.push(GrokCaptureSpec {
                    synthetic_group: synthetic,
                    field_name: name.to_string(),
                    field_type,
                });
                if !group_names.iter().any(|g| g == name) {
                    group_names.push(name.to_string());
                }
            } else {
                expanded.push_str(&format!("(?:{expanded_sub})"));
            }
            i = i + 2 + rel_end + 1;
            continue;
        }
        let ch_start = i;
        i += 1;
        while i < bytes.len() && !pattern.is_char_boundary(i) {
            i += 1;
        }
        expanded.push_str(&pattern[ch_start..i]);
    }
    Ok(expanded)
}

/// Expands and compiles a Grok pattern into a linear-time `regex-automata` pattern,
/// returning a descriptive error when any macro is unknown or the resulting regex is invalid.
pub fn compile_grok_pattern_checked(pattern: &str) -> Result<CompiledGrok, String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err("Grok pattern cannot be empty.".to_string());
    }
    let mut captures = Vec::new();
    let mut group_names = Vec::new();
    let expanded = expand_grok_recursive(trimmed, 0, &mut captures, &mut group_names)?;
    let regex =
        Regex::new(&expanded).map_err(|e| format!("Invalid Grok regular expression: {e}"))?;
    Ok(CompiledGrok {
        regex,
        captures,
        group_names,
    })
}

/// Expands standard Grok macros (`%{TYPE:name}` / `%{TYPE:name:type}`) into a
/// linear-time `regex-automata` pattern.
pub fn compile_grok_pattern(pattern: &str) -> Option<CompiledGrok> {
    compile_grok_pattern_checked(pattern).ok()
}

pub(super) fn compiled_grok_cached(pattern: &str) -> Option<Arc<CompiledGrok>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<CompiledGrok>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().get(pattern) {
        return hit.clone();
    }
    let compiled = compile_grok_pattern(pattern).map(Arc::new);
    let mut guard = cache.lock();
    if guard.len() >= MAX_CACHED_GROK_PATTERNS {
        guard.clear();
    }
    guard.insert(pattern.to_string(), compiled.clone());
    compiled
}

pub(super) type CompiledFilterCache = Mutex<HashMap<(bool, String), Arc<CompiledFilter>>>;

pub(super) fn compiled_filter_cached(
    query: &str,
    empty_query_matches: bool,
) -> Arc<CompiledFilter> {
    static CACHE: OnceLock<CompiledFilterCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (empty_query_matches, query.to_string());
    if let Some(hit) = cache.lock().get(&key) {
        return Arc::clone(hit);
    }
    let compiled = Arc::new(compile_filter(query, empty_query_matches));
    let mut guard = cache.lock();
    if guard.len() >= MAX_CACHED_FILTER_EXPRESSIONS {
        guard.clear();
    }
    guard.insert(key, Arc::clone(&compiled));
    compiled
}

/// Returns all supported built-in Grok pattern names, sorted alphabetically.
pub fn grok_pattern_names() -> Vec<&'static str> {
    let mut names = vec![
        "BASE10NUM",
        "BASE16NUM",
        "CISCOMAC",
        "COMBINEDAPACHELOG",
        "COMMONAPACHELOG",
        "COMMONMAC",
        "DATA",
        "DATE",
        "DATESTAMP",
        "DATE_EU",
        "DATE_US",
        "DAY",
        "EMAILADDRESS",
        "EMAILLOCALPART",
        "GREEDYDATA",
        "HOSTNAME",
        "HOSTPORT",
        "HOUR",
        "HTTPDATE",
        "HTTPMETHOD",
        "INT",
        "IP",
        "IPORHOST",
        "IPV4",
        "IPV6",
        "ISO8601_TIMEZONE",
        "JAVACLASS",
        "LOGLEVEL",
        "MAC",
        "MINUTE",
        "MONTH",
        "MONTHDAY",
        "MONTHNUM",
        "MONTHNUM2",
        "NONNEGINT",
        "NOTSPACE",
        "NUMBER",
        "PATH",
        "POSINT",
        "PROG",
        "QS",
        "QUOTEDSTRING",
        "SECOND",
        "SPACE",
        "SYSLOGBASE",
        "SYSLOGFACILITY",
        "SYSLOGPROG",
        "SYSLOGTIMESTAMP",
        "TIME",
        "TIMESTAMP_ISO8601",
        "TZ",
        "UNIXPATH",
        "URI",
        "URIHOST",
        "URIPARAM",
        "URIPATH",
        "URIPATHPARAM",
        "URIPROTO",
        "USER",
        "USERNAME",
        "UUID",
        "WINDOWSMAC",
        "WINPATH",
        "WORD",
        "YEAR",
    ];
    names.sort_unstable();
    names
}

/// Full 64-pattern Node `GrokPatterns.ts` catalog plus `HTTPMETHOD`.
pub(super) fn grok_macro_pattern(name: &str) -> Option<&'static str> {
    match name {
        // Primitives
        "USERNAME" => Some(r"[a-zA-Z0-9._-]+"),
        "USER" => Some(r"%{USERNAME}"),
        "INT" => Some(r"(?:[+-]?(?:[0-9]+))"),
        "BASE10NUM" => Some(r"(?:[+-]?(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+))"),
        "NUMBER" => Some(r"(?:%{BASE10NUM})"),
        "BASE16NUM" => Some(r"(?:0[xX])?(?:[0-9A-Fa-f]+)"),
        "POSINT" => Some(r"\b(?:[1-9][0-9]*)\b"),
        "NONNEGINT" => Some(r"\b(?:[0-9]+)\b"),
        "WORD" => Some(r"(?-u:\b\w+\b)"),
        "NOTSPACE" => Some(r"\S+"),
        "SPACE" => Some(r"\s*"),
        "DATA" => Some(r".*?"),
        "GREEDYDATA" => Some(r".*"),
        "QUOTEDSTRING" => Some(r#"(?:"(?:\\.|[^\\"])*"|'(?:\\.|[^\\'])*')"#),
        "QS" => Some(r"%{QUOTEDSTRING}"),
        "UUID" => Some(r"[A-Fa-f0-9]{8}-(?:[A-Fa-f0-9]{4}-){3}[A-Fa-f0-9]{12}"),

        // Network
        "IPV4" => Some(
            r"\b(?:(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\.){3}(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\b",
        ),
        "IPV6" => Some(
            r"(?:::(?:[Ff]{4}(?::0{1,4})?:)?%{IPV4}|(?:[0-9A-Fa-f]{1,4}:){1,4}:%{IPV4}|(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}|[0-9A-Fa-f]{1,4}:(?::[0-9A-Fa-f]{1,4}){1,6}|(?:[0-9A-Fa-f]{1,4}:){1,2}(?::[0-9A-Fa-f]{1,4}){1,5}|(?:[0-9A-Fa-f]{1,4}:){1,3}(?::[0-9A-Fa-f]{1,4}){1,4}|(?:[0-9A-Fa-f]{1,4}:){1,4}(?::[0-9A-Fa-f]{1,4}){1,3}|(?:[0-9A-Fa-f]{1,4}:){1,5}(?::[0-9A-Fa-f]{1,4}){1,2}|(?:[0-9A-Fa-f]{1,4}:){1,6}:[0-9A-Fa-f]{1,4}|(?:[0-9A-Fa-f]{1,4}:){1,7}:|:(?:(?::[0-9A-Fa-f]{1,4}){1,7}|:))",
        ),
        "IP" => Some(r"(?:%{IPV6}|%{IPV4})"),
        "HOSTNAME" => {
            Some(r"\b(?:[0-9A-Za-z][0-9A-Za-z-]{0,62})(?:\.(?:[0-9A-Za-z][0-9A-Za-z-]{0,62}))*\.?")
        }
        "IPORHOST" => Some(r"(?:%{IP}|%{HOSTNAME})"),
        "HOSTPORT" => Some(r"%{IPORHOST}:%{POSINT}"),
        "COMMONMAC" => Some(r"(?:(?:[A-Fa-f0-9]{2}:){5}[A-Fa-f0-9]{2})"),
        "CISCOMAC" => Some(r"(?:(?:[A-Fa-f0-9]{4}\.){2}[A-Fa-f0-9]{4})"),
        "WINDOWSMAC" => Some(r"(?:(?:[A-Fa-f0-9]{2}-){5}[A-Fa-f0-9]{2})"),
        "MAC" => Some(r"(?:%{CISCOMAC}|%{WINDOWSMAC}|%{COMMONMAC})"),
        "EMAILLOCALPART" => Some(
            r"[a-zA-Z0-9!#$%&'*+\-/=?^_{|}~]{1,64}(?:\.[a-zA-Z0-9!#$%&'*+\-/=?^_{|}~]{1,62}){0,63}",
        ),
        "EMAILADDRESS" => Some(r"%{EMAILLOCALPART}@%{HOSTNAME}"),

        // Paths and URIs
        "UNIXPATH" => Some(r"(?:/[\w_%!$@:.,+~-]*)+"),
        "WINPATH" => Some(r"(?:[A-Za-z]+:|\\)(?:\\[^\\?*]*)+"),
        "PATH" => Some(r"(?:%{UNIXPATH}|%{WINPATH})"),
        "URIPROTO" => Some(r"[A-Za-z][A-Za-z0-9+.-]+"),
        "URIHOST" => Some(r"%{IPORHOST}(?::%{POSINT})?"),
        "URIPATH" => Some(r"(?:/[A-Za-z0-9$.+!*'(){},~:;=@#%&_-]*)+"),
        "URIPARAM" => Some(r"\?[A-Za-z0-9$.+!*'|(){},~@#%&/=:;_?<>\[\]-]*"),
        "URIPATHPARAM" => Some(r"%{URIPATH}(?:%{URIPARAM})?"),
        "URI" => Some(r"%{URIPROTO}://(?:%{USER}(?::[^@]*)?@)?(?:%{URIHOST})?(?:%{URIPATHPARAM})?"),

        // Dates and times
        "MONTH" => Some(
            r"\b(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|Jun(?:e)?|Jul(?:y)?|Aug(?:ust)?|Sep(?:tember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\b",
        ),
        "MONTHNUM" => Some(r"(?:0?[1-9]|1[0-2])"),
        "MONTHNUM2" => Some(r"(?:0[1-9]|1[0-2])"),
        "MONTHDAY" => Some(r"(?:0[1-9]|[12][0-9]|3[01]|[1-9])"),
        "DAY" => Some(
            r"(?:Mon(?:day)?|Tue(?:sday)?|Wed(?:nesday)?|Thu(?:rsday)?|Fri(?:day)?|Sat(?:urday)?|Sun(?:day)?)",
        ),
        "YEAR" => Some(r"(?:\d\d){1,2}"),
        "HOUR" => Some(r"(?:2[0123]|[01]?[0-9])"),
        "MINUTE" => Some(r"(?:[0-5][0-9])"),
        "SECOND" => Some(r"(?:(?:[0-5]?[0-9]|60)(?:[:.,][0-9]+)?)"),
        "TIME" => Some(r"(?:%{HOUR}:%{MINUTE}(?::%{SECOND})?)"),
        "DATE_US" => Some(r"%{MONTHNUM}[/-]%{MONTHDAY}[/-]%{YEAR}"),
        "DATE_EU" => Some(r"%{MONTHDAY}[./-]%{MONTHNUM}[./-]%{YEAR}"),
        "DATE" => Some(r"(?:%{DATE_US}|%{DATE_EU})"),
        "ISO8601_TIMEZONE" => Some(r"(?:Z|[+-]%{HOUR}(?::?%{MINUTE})?)"),
        "TIMESTAMP_ISO8601" => Some(
            r"%{YEAR}-%{MONTHNUM2}-%{MONTHDAY}[T ]%{HOUR}:?%{MINUTE}(?::?%{SECOND})?(?:%{ISO8601_TIMEZONE})?",
        ),
        "DATESTAMP" => Some(r"%{DATE}[- ]%{TIME}"),
        "TZ" => Some(r"(?:[APMCE][SD]T|UTC|GMT)"),
        "HTTPDATE" => Some(r"%{MONTHDAY}/%{MONTH}/%{YEAR}:%{TIME} %{INT}"),
        "SYSLOGTIMESTAMP" => Some(r"%{MONTH} +%{MONTHDAY} %{TIME}"),

        // Log shapes
        "LOGLEVEL" => Some(
            r"(?:[Aa]lert|ALERT|[Tt]race|TRACE|[Dd]ebug|DEBUG|[Nn]otice|NOTICE|[Ii]nfo(?:rmation)?|INFO(?:RMATION)?|[Ww]arn(?:ing)?|WARN(?:ING)?|[Ee]rr(?:or)?|ERR(?:OR)?|[Cc]rit(?:ical)?|CRIT(?:ICAL)?|[Ff]atal|FATAL|[Ss]evere|SEVERE|[Ee]merg(?:ency)?|EMERG(?:ENCY)?)",
        ),
        "PROG" => Some(r"[\x21-\x5a\x5c\x5e-\x7e]+"),
        "SYSLOGPROG" => Some(r"%{PROG:program}(?:\[%{POSINT:pid}\])?"),
        "SYSLOGFACILITY" => Some(r"<%{NONNEGINT:facility}\.%{NONNEGINT:priority}>"),
        "SYSLOGBASE" => Some(
            r"%{SYSLOGTIMESTAMP:timestamp} (?:%{SYSLOGFACILITY} )?%{IPORHOST:logsource} %{SYSLOGPROG}:",
        ),
        "JAVACLASS" => Some(r"(?:[a-zA-Z$_][a-zA-Z$_0-9]*\.)*[a-zA-Z$_][a-zA-Z$_0-9]*"),
        "COMMONAPACHELOG" => Some(
            r#"%{IPORHOST:clientip} %{USER:ident} %{USER:auth} \[%{HTTPDATE:timestamp}\] "(?:%{WORD:verb} %{NOTSPACE:request}(?: HTTP/%{NUMBER:httpversion})?|%{DATA:rawrequest})" %{NUMBER:response} (?:%{NUMBER:bytes}|-)"#,
        ),
        "COMBINEDAPACHELOG" => Some(r"%{COMMONAPACHELOG} %{QS:referrer} %{QS:agent}"),
        "HTTPMETHOD" => Some(r"(?:GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS|CONNECT|TRACE)"),
        _ => None,
    }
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
    /// Processes `log` through all enabled pipelines sorted by `sort_order` ascending.
    pub fn process_log(log: &mut LogItemV3, pipelines: &[LogPipeline]) {
        let mut ordered: Vec<&LogPipeline> = pipelines.iter().collect();
        ordered.sort_by_key(|p| p.sort_order);

        for pipeline in ordered {
            let filter = compiled_filter_cached(&pipeline.filter_query, true);
            if !evaluate_filter(log, &filter) {
                continue;
            }
            for proc in &pipeline.processors {
                Self::apply_processor(log, proc);
            }
        }
        log.attribute_keys = log.attributes.keys().cloned().collect();
    }

    pub(super) fn apply_processor(log: &mut LogItemV3, proc: &LogPipelineProcessor) {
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
            ),
            LogPipelineProcessor::SeverityRemapper {
                source_key,
                mappings,
            } => {
                // The attribute's value, whatever its case (`applySeverityRemapper`).
                let Some(source) = log.attributes.get(source_key) else {
                    return;
                };
                let source = source.to_lowercase();
                let Some(mapping) = mappings
                    .iter()
                    .find(|mapping| mapping.match_value.to_lowercase() == source)
                else {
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
                for cat in categories {
                    let f = compiled_filter_cached(&cat.filter_query, true);
                    if evaluate_filter(log, &f) {
                        log.attributes.insert(target_key.clone(), cat.name.clone());
                        break;
                    }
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
                let Some(compiled) = compiled_grok_cached(pattern) else {
                    return;
                };
                let Some(extracted) = compiled.extract(&src_val) else {
                    return;
                };
                let prefix = normalize_target_prefix(target_prefix.as_deref());
                for (name, value) in extracted {
                    log.attributes.insert(format!("{prefix}{name}"), value);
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
                let prefix = normalize_target_prefix(target_prefix.as_deref());
                let mut parsed = std::collections::HashSet::new();
                for (k, v) in parse_key_value_pairs(
                    &src_val,
                    pair_delimiter.as_deref(),
                    kv_delimiter.as_deref(),
                ) {
                    let key = format!("{prefix}{k}");
                    // The first value of a key the line repeats; and what the log
                    // already carries, unless told to overwrite it.
                    let repeated = !parsed.insert(key.clone());
                    if repeated || (!override_on_conflict && log.attributes.contains_key(&key)) {
                        continue;
                    }
                    log.attributes.insert(key, v);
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
pub fn normalize_target_prefix(target_prefix: Option<&str>) -> String {
    let prefix = trim_js(target_prefix.unwrap_or_default());
    if prefix.is_empty() || prefix.ends_with(['.', '_', '-', ':']) {
        prefix.to_string()
    } else {
        format!("{prefix}.")
    }
}

/// Moves or copies an attribute as Node's remappers do: nothing when the
/// source is not there or, unless told to overwrite, the target is; the
/// source let go unless kept, even when it is the target.
pub(super) fn remap_attribute(
    attributes: &mut BTreeMap<String, String>,
    source_key: &str,
    target_key: &str,
    preserve_source: bool,
    override_on_conflict: bool,
) {
    let Some(value) = attributes.get(source_key).cloned() else {
        return;
    };
    if !override_on_conflict && attributes.contains_key(target_key) {
        return;
    }
    attributes.insert(target_key.to_string(), value);
    if !preserve_source {
        attributes.remove(source_key);
    }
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
    /// Processes `span` through all trace pipelines sorted by `sort_order` ascending, then reads
    /// off it as it will be stored: whether it is an entry span, and of an AI call whether it
    /// failed and the preview of the person's question, which carries what scrub rules hid in it.
    pub fn process_span(
        span: &mut SpanItemV3,
        pipelines: &[TracePipeline],
        price_overrides: &[LlmModelPrice],
    ) {
        let mut ordered: Vec<&TracePipeline> = pipelines.iter().collect();
        ordered.sort_by_key(|p| p.sort_order);

        for pipeline in ordered {
            let filter = compiled_filter_cached(&pipeline.filter_query, true);
            if !evaluate_filter(span, &filter) {
                continue;
            }
            for proc in &pipeline.processors {
                Self::apply_processor(span, proc);
            }
        }
        span.attribute_keys = span.attributes.keys().cloned().collect();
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

    pub(super) fn apply_processor(span: &mut SpanItemV3, proc: &TracePipelineProcessor) {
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
            ),
            TracePipelineProcessor::SpanNameRemapper {
                source_key,
                mappings,
            } => {
                // The span's name, or an attribute; nothing without one.
                let src = if source_key == "name" {
                    span.name.clone()
                } else {
                    span.attributes.get(source_key).cloned()
                };
                let Some(src) = src else {
                    return;
                };
                if let Some(m) = mappings.iter().find(|m| m.match_value == src) {
                    span.name = Some(m.new_name.clone());
                }
            }
            TracePipelineProcessor::StatusRemapper {
                source_key,
                mappings,
            } => {
                let Some(src) = span.attributes.get(source_key).cloned() else {
                    return;
                };
                for m in mappings {
                    if m.match_value == src {
                        span.status_code = Some(m.status_code);
                        if let Some(msg) = &m.status_message {
                            span.status_message = Some(msg.clone());
                        }
                        break;
                    }
                }
            }
            TracePipelineProcessor::SpanKindRemapper {
                source_key,
                mappings,
            } => {
                // The span's kind, or an attribute; nothing without one.
                let src = if source_key == "kind" {
                    span.kind.clone()
                } else {
                    span.attributes.get(source_key).cloned()
                };
                let Some(src) = src else {
                    return;
                };
                if let Some(m) = mappings.iter().find(|m| m.match_value == src) {
                    span.kind = Some(m.kind.clone());
                }
            }
            TracePipelineProcessor::CategoryProcessor {
                target_key,
                categories,
            } => {
                for cat in categories {
                    let f = compiled_filter_cached(&cat.filter_query, false);
                    if evaluate_filter(span, &f) {
                        span.attributes.insert(target_key.clone(), cat.name.clone());
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_grok_pattern_name_resolves_and_compiles() {
        let names = grok_pattern_names();
        assert!(names.len() >= 60);
        for name in &names {
            assert!(
                grok_macro_pattern(name).is_some(),
                "missing macro definition for {name}"
            );
            let pattern = format!("%{{{name}:val}}");
            assert!(
                compile_grok_pattern_checked(&pattern).is_ok(),
                "builtin grok macro {name} failed to compile"
            );
        }
        assert!(grok_macro_pattern("NOT_A_REAL_GROK_PATTERN").is_none());
        assert!(compile_grok_pattern_checked("%{NOT_A_REAL_GROK_PATTERN:x}").is_err());
    }
}
