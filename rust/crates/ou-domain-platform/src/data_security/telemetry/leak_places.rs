//! Pure extraction of where in a service's or RUM application's code a telemetry record came
//! from (Node's `Server/Utils/DataSecurity/Telemetry/TelemetryLeakPlaces.ts` at `9d77202ce4e`).
//!
//! Reads only the code-location attributes, instrumentation scope, in-app stack frames (or source
//! map resolved frames for RUM), scrubbed page path, metric name, and value-free templates from
//! rows returned by the telemetry leak locator. Never retains raw values.

use super::leak_template::{
    align_telemetry_leak_templates, mask_unproven_name_parts, mask_unproven_words,
    MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH,
};
use super::leak_types::{
    read_telemetry_leak_frame, telemetry_leak_place_key, TelemetryLeakFrame, TelemetryLeakPlace,
    MAX_PLACES_PER_TELEMETRY_LEAK, MAX_TELEMETRY_LEAK_FRAMES, MAX_TELEMETRY_LEAK_NAME_LENGTH,
    MAX_TELEMETRY_LEAK_PATH_LENGTH,
};
use super::scanner::TelemetrySampleSource;
use crate::data_security::rum_session_places::is_rum_session_tag_location;
use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;
use ou_ai::code_task::normalize_path;
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::text_scanner::{
    find_sensitive_values_with, Scanner, ScannerOptions, TextScanOptions,
};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_model_hooks::rum_pages::scrub_path;
use ou_telemetry::source_maps::{clean_source_path, MinifiedStackFrame, ResolvedStackFrame};
use ou_telemetry::stack_trace_parser::parse_stack_trace_all_languages;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::future::Future;
use url::Url;

/// Most of a finding's RUM records whose stacks are resolved through source maps
/// (`MAX_RUM_STACKS_RESOLVED`).
pub const MAX_RUM_STACKS_RESOLVED: usize = 3;
/// Most frames of one stack handed to source maps (`MAX_RUM_FRAMES_RESOLVED`).
pub const MAX_RUM_FRAMES_RESOLVED: usize = 20;

/// Session recorder call that gives a session its user and traits (`RUM_IDENTIFY_CALL`).
pub const RUM_IDENTIFY_CALL: &str = "identify";
/// Session recorder call that gives a session its tags (`RUM_SET_TAGS_CALL`).
pub const RUM_SET_TAGS_CALL: &str = "setTags";

const RUM_USER_DETAILS_PREFIX: &str = "sessions.identifiedUser";
const RUM_URL_ALIASES: &[&str] = &["readUrlFull", "readHttpUrl", "readPage"];
const REDACTED_PAGE: &str = "[redacted]";

fn read_cell(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn is_name_a_key(name: &str, custom_detectors: &[DataTypeDetector]) -> bool {
    if name.is_empty() {
        return false;
    }
    let scanner = if custom_detectors.is_empty() {
        Scanner::built_in().clone()
    } else {
        Scanner::new(ScannerOptions {
            custom_detectors: custom_detectors.to_vec(),
            ..ScannerOptions::default()
        })
    };
    find_sensitive_values_with(name, &scanner, &TextScanOptions::default()).is_empty()
}

fn first_text(row: &Map<String, Value>, aliases: &[&str]) -> String {
    for &alias in aliases {
        let raw = read_cell(row.get(alias));
        let text = js_trim(&raw);
        if !text.is_empty() {
            return text.to_string();
        }
    }
    String::new()
}

fn read_line_number(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let line: i64 = trimmed.parse().ok()?;
    (line > 0 && line < 10_000_000)
        .then(|| u32::try_from(line).ok())
        .flatten()
}

fn read_name(value: &str) -> String {
    let replaced: String = value
        .chars()
        .map(|ch| {
            if (ch as u32) <= 0x1f || ch == '\u{7f}' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    utf16_prefix(&collapsed, MAX_TELEMETRY_LEAK_NAME_LENGTH).to_string()
}

/// Normalizes a file path from a telemetry record into a repository-relative path
/// (`toLeakFilePath`). Returns `""` for non-project or dependency paths.
pub fn to_leak_file_path(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let stripped = if value.len() >= 7 && value[..7].eq_ignore_ascii_case("file://") {
        &value[7..]
    } else {
        value
    };
    let Some(normalized) = normalize_path(stripped) else {
        return String::new();
    };
    utf16_prefix(&normalized, MAX_TELEMETRY_LEAK_PATH_LENGTH).to_string()
}

fn read_function_name(row: &Map<String, Value>) -> String {
    let name = read_name(&first_text(row, &["readFunction1", "readFunction2"]));
    let namespace = read_name(&read_cell(row.get("readNamespace")));
    if name.is_empty() {
        return String::new();
    }
    if !namespace.is_empty() && !name.starts_with(&namespace) {
        read_name(&format!("{namespace}.{name}"))
    } else {
        name
    }
}

fn apply_code_location(place: &mut TelemetryLeakPlace, row: &Map<String, Value>) {
    let file_path = to_leak_file_path(&first_text(row, &["readFile1", "readFile2"]));
    let function_name = read_function_name(row);
    let line_number = read_line_number(&first_text(row, &["readLine1", "readLine2"]));
    let scope_name = read_name(&read_cell(row.get("readScope")));
    if !file_path.is_empty() {
        place.file_path = Some(file_path.clone());
        if let Some(line) = line_number {
            place.line_number = Some(line);
        }
    }
    if !function_name.is_empty() {
        place.function_name = Some(function_name);
    }
    if !scope_name.is_empty() {
        place.scope_name = Some(scope_name);
    }
}

/// Extracts up to `MAX_TELEMETRY_LEAK_FRAMES` in-app frames from an exception row (`readOwnFrames`).
pub fn read_own_frames(row: &Map<String, Value>) -> Vec<TelemetryLeakFrame> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StoredFrame {
        #[serde(default)]
        function_name: String,
        #[serde(default)]
        file_name: String,
        #[serde(default)]
        line_number: i64,
        #[serde(default = "default_true")]
        in_app: bool,
    }
    fn default_true() -> bool {
        true
    }

    let mut frames: Vec<StoredFrame> = Vec::new();
    let parsed_frames = read_cell(row.get("readFrames"));
    if !parsed_frames.is_empty() && parsed_frames != "[]" {
        if let Ok(parsed) = serde_json::from_str::<Vec<StoredFrame>>(&parsed_frames) {
            frames = parsed;
        }
    }
    if frames.is_empty() {
        let stack_trace = read_cell(row.get("readStackTrace"));
        if !stack_trace.is_empty() {
            frames = parse_stack_trace_all_languages(&stack_trace)
                .into_iter()
                .map(|f| StoredFrame {
                    function_name: f.function_name,
                    file_name: f.file_name,
                    line_number: f.line_number.map_or(0, i64::from),
                    in_app: f.in_app,
                })
                .collect();
        }
    }

    let mut own = Vec::new();
    for frame in frames {
        if !frame.in_app {
            continue;
        }
        let file_path = to_leak_file_path(&frame.file_name);
        if file_path.is_empty() {
            continue;
        }
        let fn_name = read_name(&frame.function_name);
        let function_name = (!fn_name.is_empty() && fn_name != "<anonymous>").then_some(fn_name);
        let line_number = (frame.line_number > 0 && frame.line_number < 10_000_000)
            .then(|| u32::try_from(frame.line_number).ok())
            .flatten();
        own.push(TelemetryLeakFrame {
            file_path,
            function_name,
            line_number,
        });
        if own.len() >= MAX_TELEMETRY_LEAK_FRAMES {
            break;
        }
    }
    own
}

/// Parses minified JavaScript stack frames for source-map resolution (`readMinifiedFrames`).
pub fn read_minified_frames(stack_trace: &str) -> Vec<MinifiedStackFrame> {
    if stack_trace.trim().is_empty() {
        return Vec::new();
    }
    parse_stack_trace_all_languages(stack_trace)
        .into_iter()
        .take(MAX_RUM_FRAMES_RESOLVED)
        .map(|frame| MinifiedStackFrame {
            function_name: frame.function_name,
            file_name: frame.file_name,
            line_number: frame.line_number.unwrap_or(0),
            column_number: frame.column_number,
            in_app: frame.in_app,
        })
        .collect()
}

/// Converts source-map-resolved frames to own original files (`toOwnResolvedFrames`).
pub fn to_own_resolved_frames(frames: &[ResolvedStackFrame]) -> Vec<TelemetryLeakFrame> {
    let mut own = Vec::new();
    for frame in frames {
        let file_path = if frame.resolved {
            clean_source_path(frame.original_file_name.as_deref().unwrap_or_default())
        } else {
            String::new()
        };
        if file_path.is_empty() || !frame.in_app || file_path.contains("node_modules/") {
            continue;
        }
        let raw_fn = frame
            .original_function_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(frame.function_name.as_str());
        let fn_name = utf16_prefix(raw_fn, MAX_TELEMETRY_LEAK_NAME_LENGTH).to_string();
        let function_name = (!fn_name.is_empty() && fn_name != "<anonymous>").then_some(fn_name);
        let line_number = frame.original_line_number.filter(|&n| n > 0);
        own.push(TelemetryLeakFrame {
            file_path: utf16_prefix(&file_path, MAX_TELEMETRY_LEAK_PATH_LENGTH).to_string(),
            function_name,
            line_number,
        });
        if own.len() >= MAX_TELEMETRY_LEAK_FRAMES {
            break;
        }
    }
    own
}

/// Resolves up to `MAX_RUM_STACKS_RESOLVED` RUM JavaScript stacks through source maps and drops
/// raw `readStackTrace` from every row (`resolveRumStacks`).
pub async fn resolve_rum_stacks<F, Fut>(rows: &mut [Map<String, Value>], mut resolve: F)
where
    F: FnMut(String, Vec<MinifiedStackFrame>) -> Fut,
    Fut: Future<Output = Vec<ResolvedStackFrame>>,
{
    let mut resolved_cache: HashMap<String, Vec<TelemetryLeakFrame>> = HashMap::new();
    let mut stacks_resolved = 0usize;

    for row in rows.iter_mut() {
        let stack_trace = row
            .remove("readStackTrace")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let service_version = row
            .get("readServiceVersion")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if stack_trace.is_empty() || service_version.is_empty() {
            continue;
        }
        let key = format!("{service_version}\u{0}{stack_trace}");
        let frames = if let Some(cached) = resolved_cache.get(&key) {
            cached.clone()
        } else {
            if stacks_resolved >= MAX_RUM_STACKS_RESOLVED {
                continue;
            }
            stacks_resolved += 1;
            let minified = read_minified_frames(&stack_trace);
            let computed = if minified.is_empty() {
                Vec::new()
            } else {
                let raw = resolve(service_version, minified).await;
                to_own_resolved_frames(&raw)
            };
            resolved_cache.insert(key, computed.clone());
            computed
        };

        if !frames.is_empty() {
            if let Ok(val) = serde_json::to_value(&frames) {
                row.insert("readResolvedFrames".to_string(), val);
            }
        }
    }
}

/// Scrubs a URL to its path + optional hash router route (`UrlScrubber.getScrubbedPage`).
pub fn get_scrubbed_page(raw_url: &str) -> String {
    if raw_url.is_empty() {
        return REDACTED_PAGE.to_string();
    }
    let base = Url::parse("https://redacted.invalid").ok();
    let parsed = Url::parse(raw_url)
        .ok()
        .or_else(|| base.as_ref().and_then(|b| b.join(raw_url).ok()));
    let Some(parsed) = parsed else {
        return REDACTED_PAGE.to_string();
    };
    let path = scrub_path(parsed.path());
    let hash_route = parsed
        .fragment()
        .and_then(|frag| {
            let prefix = if frag.starts_with("!/") {
                "#!"
            } else if frag.starts_with('/') {
                "#"
            } else {
                return None;
            };
            let route_part = frag.strip_prefix('!').unwrap_or(frag);
            let route = route_part.split('?').next().unwrap_or(route_part);
            Some(format!("{prefix}{}", scrub_path(route)))
        })
        .unwrap_or_default();
    let page = format!("{path}{hash_route}");
    if page.is_empty() || page == REDACTED_PAGE {
        REDACTED_PAGE.to_string()
    } else {
        page
    }
}

/// Reads the scrubbed page path from a RUM row and turns it into a template (`readRumPage`).
pub fn read_rum_page<F>(row: &Map<String, Value>, template_of: &F) -> String
where
    F: Fn(&str) -> String,
{
    let read_path = js_trim(&read_cell(row.get("readUrlPath"))).to_string();
    let named = first_text(row, RUM_URL_ALIASES);
    let path = if read_path.starts_with('/') {
        read_path
    } else {
        String::new()
    };
    let lower_scheme: String = named.chars().take(8).collect::<String>().to_lowercase();
    let url = if lower_scheme.starts_with("https://") || lower_scheme.starts_with("http://") {
        named
    } else {
        String::new()
    };
    let page = if !path.is_empty() {
        get_scrubbed_page(&format!("https://page.invalid{path}"))
    } else if !url.is_empty() {
        get_scrubbed_page(&url)
    } else {
        String::new()
    };
    if page.is_empty() || page == REDACTED_PAGE {
        return String::new();
    }
    utf16_prefix(&template_of(&page), MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH).to_string()
}

/// Reads source-map-resolved frames previously attached to a RUM row (`readResolvedFrames`).
pub fn read_resolved_frames(row: &Map<String, Value>) -> Vec<TelemetryLeakFrame> {
    let Some(items) = row.get("readResolvedFrames").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| {
            let mut frame = read_telemetry_leak_frame(v)?;
            let normalized = to_leak_file_path(&frame.file_path);
            if normalized.is_empty() {
                return None;
            }
            frame.file_path = normalized;
            Some(frame)
        })
        .take(MAX_TELEMETRY_LEAK_FRAMES)
        .collect()
}

fn apply_rum_code_location(place: &mut TelemetryLeakPlace, row: &Map<String, Value>) {
    apply_code_location(place, row);
    let frames = read_resolved_frames(row);
    if let Some(top) = frames.first() {
        place.file_path = Some(top.file_path.clone());
        if let Some(fn_name) = top.function_name.as_ref() {
            place.function_name = Some(fn_name.clone());
        }
        if let Some(line) = top.line_number {
            place.line_number = Some(line);
        }
    }
    if !frames.is_empty() {
        place.frames = Some(frames);
    }
}

/// Reads the place one telemetry row names (`readLeakPlaceOfRow`).
pub fn read_leak_place_of_row<F>(
    source: TelemetrySampleSource,
    row: &Map<String, Value>,
    location: &str,
    template_of: &F,
    custom_detectors: &[DataTypeDetector],
) -> Option<TelemetryLeakPlace>
where
    F: Fn(&str) -> String,
{
    let mut place = TelemetryLeakPlace::empty(1);

    match source {
        TelemetrySampleSource::Logs => {
            apply_code_location(&mut place, row);
            let template = template_of(&read_cell(row.get("readBody")));
            if !template.is_empty() {
                place.template = Some(template);
            }
        }
        TelemetrySampleSource::Traces | TelemetrySampleSource::AiConversations => {
            apply_code_location(&mut place, row);
            let span_name = template_of(&read_cell(row.get("readName")));
            if !span_name.is_empty() {
                place.span_name = Some(span_name);
            }
        }
        TelemetrySampleSource::Exceptions => {
            apply_code_location(&mut place, row);
            let frames = read_own_frames(row);
            if let Some(top) = frames.first() {
                place.file_path = Some(top.file_path.clone());
                if let Some(fn_name) = top.function_name.as_ref() {
                    place.function_name = Some(fn_name.clone());
                }
                if let Some(line) = top.line_number {
                    place.line_number = Some(line);
                }
            }
            if !frames.is_empty() {
                place.frames = Some(frames);
            }
            let exception_type = template_of(&read_name(&read_cell(row.get("readExceptionType"))));
            if !exception_type.is_empty() {
                place.exception_type = Some(exception_type);
            }
            if location == "message" || location == "stackTrace" {
                let template = template_of(&read_cell(row.get("readMessage")));
                if !template.is_empty() {
                    place.template = Some(template);
                }
            }
        }
        TelemetrySampleSource::RumLogs | TelemetrySampleSource::RumSpans => {
            apply_rum_code_location(&mut place, row);
            let page = read_rum_page(row, template_of);
            if !page.is_empty() {
                place.page = Some(page);
            }
            if source == TelemetrySampleSource::RumLogs {
                let template = template_of(&read_cell(row.get("readBody")));
                if !template.is_empty() {
                    place.template = Some(template);
                }
            } else {
                let span_name = template_of(&read_cell(row.get("readName")));
                if !span_name.is_empty() {
                    place.span_name = Some(span_name);
                }
            }
        }
        TelemetrySampleSource::RumSessions => {
            let page = read_rum_page(row, template_of);
            if !page.is_empty() {
                place.page = Some(page);
            }
            let recorder_call = if location.starts_with(RUM_USER_DETAILS_PREFIX) {
                Some(RUM_IDENTIFY_CALL)
            } else if is_rum_session_tag_location(Some(location)) {
                Some(RUM_SET_TAGS_CALL)
            } else {
                None
            };
            if let Some(call) = recorder_call {
                place.recorder_call = Some(call.to_string());
            }
        }
        TelemetrySampleSource::Metrics => {
            let metric_name = read_cell(row.get("readMetricName"));
            if location != METRIC_NAME_LOCATION && is_name_a_key(&metric_name, custom_detectors) {
                let cleaned = read_name(&metric_name);
                if !cleaned.is_empty() {
                    place.metric_name = Some(cleaned);
                }
            } else {
                let template = template_of(&metric_name);
                if !template.is_empty() {
                    place.template = Some(template);
                }
            }
        }
    }

    telemetry_leak_place_key(&place).map(|_| place)
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// Extracts, aligns, masks unproven words in, deduplicates, and ranks up to
/// `MAX_PLACES_PER_TELEMETRY_LEAK` places from raw locator rows (`readLeakPlaces`).
pub fn read_leak_places<F>(
    source: TelemetrySampleSource,
    rows: &[Map<String, Value>],
    location: &str,
    template_of: &F,
    custom_detectors: &[DataTypeDetector],
) -> Vec<TelemetryLeakPlace>
where
    F: Fn(&str) -> String,
{
    let mut read: Vec<TelemetryLeakPlace> = Vec::new();
    for row in rows {
        if let Some(place) =
            read_leak_place_of_row(source, row, location, template_of, custom_detectors)
        {
            read.push(place);
        }
    }

    let mut by_line: HashMap<String, Vec<String>> = HashMap::new();
    for place in &read {
        if let (Some(template), Some(file_path), Some(line_number)) = (
            place.template.as_ref(),
            place.file_path.as_ref(),
            place.line_number,
        ) {
            let line = format!("{file_path}:{line_number}");
            by_line.entry(line).or_default().push(template.clone());
        }
    }

    let mut aligned: HashMap<String, HashMap<String, String>> = HashMap::new();
    for (line, templates) in by_line {
        aligned.insert(line, align_telemetry_leak_templates(&templates));
    }

    let mut merged: HashMap<String, TelemetryLeakPlace> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for place in read {
        let line = match (place.file_path.as_deref(), place.line_number) {
            (Some(file_path), Some(line_number)) => format!("{file_path}:{line_number}"),
            _ => String::new(),
        };
        let mut kept = place.clone();
        kept.template = place.template.as_deref().and_then(|t| {
            let aligned_template = aligned
                .get(&line)
                .and_then(|map| map.get(t))
                .map(String::as_str)
                .unwrap_or(t);
            non_empty(mask_unproven_words(aligned_template))
        });
        kept.span_name = place
            .span_name
            .as_deref()
            .and_then(|s| non_empty(mask_unproven_words(s)));
        kept.page = place
            .page
            .as_deref()
            .and_then(|p| non_empty(mask_unproven_words(p)));
        kept.metric_name = place
            .metric_name
            .as_deref()
            .and_then(|m| non_empty(mask_unproven_name_parts(m)));

        let Some(key) = telemetry_leak_place_key(&kept) else {
            continue;
        };
        if let Some(seen) = merged.get_mut(&key) {
            seen.record_count = seen.record_count.saturating_add(kept.record_count);
        } else {
            order.push(key.clone());
            merged.insert(key, kept);
        }
    }

    let mut values: Vec<TelemetryLeakPlace> = order
        .into_iter()
        .filter_map(|key| merged.remove(&key))
        .collect();
    values.sort_by_key(|left| std::cmp::Reverse(left.record_count));
    values.truncate(MAX_PLACES_PER_TELEMETRY_LEAK);
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::telemetry::leak_template::build_telemetry_leak_template;
    use serde_json::json;

    #[test]
    fn reads_and_deduplicates_log_and_rum_places() {
        let name_of = |id: &str| match id {
            "email-address" => "Email address".to_string(),
            other => other.to_string(),
        };
        let template_of = |text: &str| build_telemetry_leak_template(text, &[], &name_of);

        let r1 = json!({
            "readFile1": "/app/src/signup.ts",
            "readLine1": "42",
            "readFunction1": "createUser",
            "readBody": "User alice@example.com signed up for Ada"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let r2 = json!({
            "readFile1": "/app/src/signup.ts",
            "readLine1": "42",
            "readFunction1": "createUser",
            "readBody": "User bob@example.com signed up for Grace"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let places = read_leak_places(
            TelemetrySampleSource::Logs,
            &[r1, r2],
            "body",
            &template_of,
            &[],
        );
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].file_path.as_deref(), Some("src/signup.ts"));
        assert_eq!(places[0].line_number, Some(42));
        assert_eq!(places[0].record_count, 2);
        assert_eq!(
            places[0].template.as_deref(),
            Some("User <Email address> signed up for <value>")
        );

        let rum_row = json!({
            "readPage": "https://shop.example.com/users/alice@example.com/orders?token=secret#/checkout"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let rum_places = read_leak_places(
            TelemetrySampleSource::RumSessions,
            &[rum_row],
            "sessions.tags.email",
            &template_of,
            &[],
        );
        assert_eq!(rum_places.len(), 1);
        assert_eq!(rum_places[0].recorder_call.as_deref(), Some("setTags"));
        assert_eq!(
            rum_places[0].page.as_deref(),
            Some("/users/[redacted]/orders#/checkout")
        );
    }
}
