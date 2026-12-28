//! What OneUptime AI and Code are told of an exception's stack trace: its frames resolved
//! through the source maps uploaded for its release (Node's `ExceptionStackFrameEnricher`,
//! #13185), so a minified bundle's `dist/main.a8f1b2.js:1:48219` reads as the line of source
//! it was ([`ou_telemetry::source_maps`] resolves them).
//!
//! - Only a trace with a frame of a script is looked up, of an exception with a service and a
//!   release: any other is told as it was reported, with no read.
//! - The release it was last seen in is tried, then the one it was first seen in; the first
//!   that resolves a frame wins.
//! - At most 64 KiB of the trace and its first 100 frames are read, and a resolve that takes
//!   longer than 3 seconds is given up. A failure is never the caller's: what is not resolved
//!   is told as it was reported.
//! - A line of source is cut to 240 characters and redacted as the AI toolbox redacts what it
//!   hands a model.
//!
//! Node also kept each answer for five minutes (a release with no maps for one): this server
//! reads the maps each time it is asked.

use std::collections::HashSet;
use std::time::Duration;

use futures::stream::StreamExt;

use ou_telemetry::source_maps::{
    can_resolve, clean_source_path, normalize_path, resolve_frames_for_service, MinifiedStackFrame,
    ResolveStackTraceResult, ResolvedStackFrame, SourceCodeSnippet,
};
use ou_telemetry::stack_trace_parser::parse_stack_trace_all_languages;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::code_task::{utf16_len, utf16_prefix};
use crate::redaction::ToolResultSerializer;

/// The most frames of a trace read (`MAX_ENRICHED_FRAMES`).
pub const MAX_ENRICHED_FRAMES: usize = 100;
/// The most of a trace read, in UTF-16 units (`MAX_STACK_TRACE_INPUT_LENGTH`).
pub const MAX_STACK_TRACE_INPUT_LENGTH: usize = 64 * 1024;
/// How long a resolve may take (`DEFAULT_ENRICH_TIMEOUT_MS`).
pub const ENRICH_TIMEOUT: Duration = Duration::from_millis(3_000);
/// How many lines of each snippet of source are shown, and how long a line
/// (`DEFAULT_MAX_SNIPPET_LINES`, `DEFAULT_MAX_SNIPPET_LINE_LENGTH`).
const DEFAULT_MAX_SNIPPET_LINES: usize = 7;
const DEFAULT_MAX_SNIPPET_LINE_LENGTH: usize = 240;
/// The releases tried: the one last seen in, then the one first seen in.
const MAX_RELEASE_CANDIDATES: usize = 2;
/// The most lines before a trace's frames kept above them (`MAX_HEADER_LINES`).
const MAX_HEADER_LINES: usize = 5;
/// The files a source map can be of.
const JS_TS_EXTENSIONS: [&str; 8] = ["js", "mjs", "cjs", "jsx", "ts", "tsx", "mts", "cts"];

/// An exception's stack trace as it is told (`EnrichedExceptionStackTrace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrichedStackTrace {
    /// Its frames, each resolved or as it was reported.
    pub frames: Vec<ResolvedStackFrame>,
    /// How many of them resolved.
    pub resolved_count: usize,
    /// How many maps the release had, and how many were left out for the byte budget.
    pub source_map_count: usize,
    pub source_maps_skipped_for_size: usize,
    /// The release whose maps resolved them.
    pub resolved_service_version: Option<String>,
    /// The trace written again with the original lines - or as it was reported, when none
    /// resolved.
    pub enriched_stack_trace: String,
    /// Whether the resolve was given up for taking too long.
    pub timed_out: bool,
}

impl EnrichedStackTrace {
    /// The trace as it was reported: `frames` resolved through no map.
    fn unresolved(raw_stack_trace: &str, frames: &[MinifiedStackFrame], timed_out: bool) -> Self {
        let frames: Vec<ResolvedStackFrame> =
            frames.iter().map(ResolvedStackFrame::unresolved).collect();
        Self {
            enriched_stack_trace: format_enriched_stack_trace(raw_stack_trace, &frames),
            frames,
            resolved_count: 0,
            source_map_count: 0,
            source_maps_skipped_for_size: 0,
            resolved_service_version: None,
            timed_out,
        }
    }

    /// Whether any frame resolved: only then is the trace told otherwise than reported.
    pub fn is_resolved(&self) -> bool {
        self.resolved_count > 0
    }
}

/// The exception whose trace is resolved (`EnrichExceptionStackTraceInput`).
#[derive(Debug, Clone, Copy)]
pub struct EnrichInput<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// The service it is of (its `primaryEntityId`).
    pub service_id: Option<&'a str>,
    /// The release it was last seen in, and the one it was first seen in.
    pub service_version: Option<&'a str>,
    pub fallback_service_version: Option<&'a str>,
    /// Its stack trace, as it was reported.
    pub stack_trace: &'a str,
    /// Whether the lines of source around each resolved frame are kept.
    pub include_snippets: bool,
}

/// `input`'s stack trace resolved through the source maps `pool` holds for its release
/// (`enrich`), at most `max_bytes` of them read: as it was reported when there is no pool, no
/// service, no release, no frame of a script, no map that resolves a frame, or when the
/// resolve takes longer than [`ENRICH_TIMEOUT`].
pub async fn enrich(
    pool: Option<&PgPool>,
    input: EnrichInput<'_>,
    max_bytes: usize,
) -> EnrichedStackTrace {
    let raw_stack_trace = utf16_prefix(input.stack_trace, MAX_STACK_TRACE_INPUT_LENGTH);
    let frames = parse_stack_trace_frames(raw_stack_trace);
    let unresolved =
        |timed_out: bool| EnrichedStackTrace::unresolved(raw_stack_trace, &frames, timed_out);
    let service_id = input
        .service_id
        .map(str::trim)
        .and_then(|id| Uuid::parse_str(id).ok());
    let releases = release_candidates(input.service_version, input.fallback_service_version);
    let (Some(pool), Some(service_id)) = (pool, service_id) else {
        return unresolved(false);
    };
    if frames.is_empty() || releases.is_empty() || !frames.iter().any(is_source_map_candidate) {
        return unresolved(false);
    }
    let resolve = resolve_releases(
        pool,
        input.project_id,
        service_id,
        &releases,
        &frames,
        max_bytes,
    );
    match tokio::time::timeout(ENRICH_TIMEOUT, resolve).await {
        Ok(Some((resolved, release))) => {
            let frames: Vec<ResolvedStackFrame> = resolved
                .frames
                .into_iter()
                .map(|frame| clean_frame(frame, input.include_snippets))
                .collect();
            let resolved_count = frames.iter().filter(|frame| frame.resolved).count();
            EnrichedStackTrace {
                enriched_stack_trace: format_enriched_stack_trace(raw_stack_trace, &frames),
                frames,
                resolved_count,
                source_map_count: resolved.source_map_count,
                source_maps_skipped_for_size: resolved.source_maps_skipped_for_size,
                resolved_service_version: (resolved_count > 0).then_some(release),
                timed_out: false,
            }
        }
        Ok(None) => unresolved(false),
        Err(_) => {
            tracing::debug!(
                project_id = %input.project_id,
                service_id = %service_id,
                "resolving a stack trace through its source maps took too long"
            );
            unresolved(true)
        }
    }
}

/// How many of a batch's traces are resolved at once (`DEFAULT_BATCH_CONCURRENCY`).
pub const BATCH_CONCURRENCY: usize = 4;
/// How long a whole batch may take (`DEFAULT_BATCH_TIMEOUT_MS`).
pub const BATCH_TIMEOUT: Duration = Duration::from_millis(5_000);

/// Each of `inputs` resolved as [`enrich`] resolves it (`enrichBatch`), [`BATCH_CONCURRENCY`]
/// at a time and all of them within [`BATCH_TIMEOUT`]: one the time runs out on is told as it
/// was reported. In `inputs`' order.
pub async fn enrich_batch(
    pool: Option<&PgPool>,
    inputs: &[EnrichInput<'_>],
    max_bytes: usize,
) -> Vec<EnrichedStackTrace> {
    let deadline = tokio::time::Instant::now() + BATCH_TIMEOUT;
    let resolves: Vec<_> = inputs
        .iter()
        .map(|input| enrich_by(pool, *input, max_bytes, deadline))
        .collect();
    futures::stream::iter(resolves)
        .buffered(BATCH_CONCURRENCY)
        .collect()
        .await
}

/// `input` resolved as [`enrich`] resolves it, by `deadline`: past it, as it was reported.
async fn enrich_by(
    pool: Option<&PgPool>,
    input: EnrichInput<'_>,
    max_bytes: usize,
    deadline: tokio::time::Instant,
) -> EnrichedStackTrace {
    tokio::time::timeout_at(deadline, enrich(pool, input, max_bytes))
        .await
        .unwrap_or_else(|_| reported(input.stack_trace, true))
}

/// `stack_trace` told as it was reported, resolved through no map.
fn reported(stack_trace: &str, timed_out: bool) -> EnrichedStackTrace {
    let raw_stack_trace = utf16_prefix(stack_trace, MAX_STACK_TRACE_INPUT_LENGTH);
    EnrichedStackTrace::unresolved(
        raw_stack_trace,
        &parse_stack_trace_frames(raw_stack_trace),
        timed_out,
    )
}

/// The first release whose maps resolve a frame, or the one whose maps came closest
/// (`executeResolve`), with the release.
async fn resolve_releases(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    releases: &[String],
    frames: &[MinifiedStackFrame],
    max_bytes: usize,
) -> Option<(ResolveStackTraceResult, String)> {
    let project = project_id.to_string();
    let service = service_id.to_string();
    let mut best: Option<(ResolveStackTraceResult, String)> = None;
    for release in releases {
        let resolved =
            resolve_frames_for_service(Some(pool), &project, &service, release, frames, max_bytes)
                .await;
        let is_better = best.as_ref().is_none_or(|(best, _)| {
            resolved.resolved_count > best.resolved_count
                || (resolved.resolved_count == best.resolved_count
                    && resolved.source_map_count > best.source_map_count)
        });
        let resolved_any = resolved.resolved_count > 0;
        if is_better {
            best = Some((resolved, release.clone()));
        }
        if resolved_any {
            break;
        }
    }
    best
}

/// A resolved frame as it is told: its original path without the bundler's scheme, query and
/// hash, and its snippet held to [`DEFAULT_MAX_SNIPPET_LINES`] lines, each cut and redacted -
/// or none, when snippets are not asked for.
fn clean_frame(frame: ResolvedStackFrame, include_snippets: bool) -> ResolvedStackFrame {
    let original_file_name = frame
        .original_file_name
        .as_deref()
        .map(|name| strip_query_and_hash(&clean_source_path(name)).to_string());
    let source_code_snippet = if include_snippets {
        frame.source_code_snippet.and_then(bound_snippet)
    } else {
        None
    };
    ResolvedStackFrame {
        original_file_name,
        source_code_snippet,
        ..frame
    }
}

/// `snippet` held to its first lines, each cut and redacted (`sanitizeAndBoundSnippet`).
fn bound_snippet(snippet: SourceCodeSnippet) -> Option<SourceCodeSnippet> {
    if snippet.lines.is_empty() {
        return None;
    }
    let lines = snippet
        .lines
        .iter()
        .take(DEFAULT_MAX_SNIPPET_LINES)
        .map(|line| redact(&clip(line, DEFAULT_MAX_SNIPPET_LINE_LENGTH)))
        .collect();
    Some(SourceCodeSnippet { lines, ..snippet })
}

/// `line` cut to `max` UTF-16 units, ending in `...` when it was longer.
fn clip(line: &str, max: usize) -> String {
    if utf16_len(line) > max {
        format!("{}...", utf16_prefix(line, max))
    } else {
        line.to_string()
    }
}

fn redact(text: &str) -> String {
    ToolResultSerializer::redact(text).text
}

/// `source_path` without its query and hash (`stripSourcePathQueryAndHash`).
pub fn strip_query_and_hash(source_path: &str) -> &str {
    let cleaned = source_path.trim();
    let cleaned = cleaned.split('?').next().unwrap_or(cleaned);
    cleaned.split('#').next().unwrap_or(cleaned)
}

/// The releases a trace is looked up in, the one last seen in first, each once
/// (`collectReleaseCandidates`).
fn release_candidates(primary: Option<&str>, fallback: Option<&str>) -> Vec<String> {
    let mut releases: Vec<String> = Vec::new();
    for candidate in [primary, fallback].into_iter().flatten() {
        let release = candidate.trim();
        if !release.is_empty() && !releases.iter().any(|kept| kept == release) {
            releases.push(release.to_string());
            if releases.len() >= MAX_RELEASE_CANDIDATES {
                break;
            }
        }
    }
    releases
}

/// Whether a frame may resolve through a source map (`isSourceMapCandidateFrame`): it names a
/// file and a line, and the file is a script's - or a bundle's address with no extension. A
/// Python, Go or Java frame is never looked up.
pub fn is_source_map_candidate(frame: &MinifiedStackFrame) -> bool {
    if !can_resolve(frame) {
        return false;
    }
    let normalized = normalize_path(&frame.file_name);
    if normalized.is_empty() {
        return false;
    }
    let base_name = normalized.rsplit('/').next().unwrap_or(&normalized);
    match base_name.rfind('.') {
        Some(dot) if dot > 0 && dot < base_name.len() - 1 => {
            let extension = base_name[dot + 1..].to_ascii_lowercase();
            JS_TS_EXTENSIONS.contains(&extension.as_str())
        }
        _ => {
            let file_name = frame.file_name.trim();
            ["http://", "https://"].iter().any(|scheme| {
                file_name
                    .get(..scheme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            })
        }
    }
}

/// A stack trace's first frames, as the stack trace parser reads them
/// (`parseStackTraceFrames`).
pub fn parse_stack_trace_frames(stack_trace: &str) -> Vec<MinifiedStackFrame> {
    if stack_trace.trim().is_empty() {
        return Vec::new();
    }
    let bounded = utf16_prefix(stack_trace, MAX_STACK_TRACE_INPUT_LENGTH);
    parse_stack_trace_all_languages(bounded)
        .into_iter()
        .take(MAX_ENRICHED_FRAMES)
        .map(|frame| MinifiedStackFrame {
            function_name: frame.function_name,
            file_name: frame.file_name,
            line_number: frame.line_number.unwrap_or(0),
            column_number: frame.column_number,
            in_app: frame.in_app,
        })
        .collect()
}

/// The frames written back as a V8 stack trace (`formatEnrichedStackTrace`): the lines above
/// the raw trace's frames, then a line for each frame, at its original place when it
/// resolved. With none resolved, the raw trace as it was.
pub fn format_enriched_stack_trace(raw_stack_trace: &str, frames: &[ResolvedStackFrame]) -> String {
    let frame_lines = frames
        .iter()
        .map(frame_line)
        .filter(|line| !line.is_empty());
    if !frames.iter().any(|frame| frame.resolved) {
        if !raw_stack_trace.is_empty() {
            return raw_stack_trace.to_string();
        }
        return frame_lines.collect::<Vec<_>>().join("\n");
    }
    leading_header_lines(raw_stack_trace)
        .into_iter()
        .chain(frame_lines)
        .collect::<Vec<_>>()
        .join("\n")
}

/// One frame as V8 writes it (`formatSingleFrameLine`).
fn frame_line(frame: &ResolvedStackFrame) -> String {
    let original = frame
        .original_file_name
        .as_deref()
        .zip(frame.original_line_number)
        .filter(|(name, line)| frame.resolved && !name.is_empty() && *line > 0);
    let (file_name, line_number, column_number) = match original {
        Some((name, line)) => (name, line, frame.original_column_number),
        None => (
            frame.file_name.as_str(),
            frame.line_number,
            frame.column_number,
        ),
    };
    let function_name = original
        .and(frame.original_function_name.as_deref())
        .filter(|name| !name.is_empty())
        .unwrap_or(&frame.function_name);
    let location = if !file_name.is_empty() && line_number > 0 {
        match column_number {
            Some(column) => format!("{file_name}:{line_number}:{column}"),
            None => format!("{file_name}:{line_number}"),
        }
    } else {
        file_name.to_string()
    };
    let is_named = !function_name.is_empty() && function_name != "<anonymous>";
    if is_named && !location.is_empty() {
        format!("    at {function_name} ({location})")
    } else if !location.is_empty() {
        format!("    at {location}")
    } else if !function_name.is_empty() {
        format!("    at {function_name}")
    } else {
        String::new()
    }
}

/// The lines above a trace's frames - its error's type and message - at most
/// [`MAX_HEADER_LINES`] of them (`extractLeadingHeaderLines`).
fn leading_header_lines(raw_stack_trace: &str) -> Vec<String> {
    let mut headers = Vec::new();
    for raw_line in raw_stack_trace.split('\n') {
        if headers.len() >= MAX_HEADER_LINES {
            break;
        }
        let raw_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_frame = trimmed.starts_with("at ")
            || trimmed.starts_with("File ")
            || trimmed.starts_with("from ")
            || is_browser_frame(trimmed)
            || !parse_stack_trace_all_languages(trimmed).is_empty();
        if is_frame {
            break;
        }
        headers.push(raw_line.trim_end().to_string());
    }
    headers
}

/// Whether `line` is a Firefox or Safari frame, `name@https://...`
/// (`^[^@\s]+@(?:https?://|webpack:|file:|\[native code\]|self-hosted:)`).
fn is_browser_frame(line: &str) -> bool {
    let Some((name, rest)) = line.split_once('@') else {
        return false;
    };
    !name.is_empty()
        && !name.chars().any(char::is_whitespace)
        && [
            "http://",
            "https://",
            "webpack:",
            "file:",
            "[native code]",
            "self-hosted:",
        ]
        .iter()
        .any(|start| rest.starts_with(start))
}

/// The source around the first resolved frames, the application's first, each once
/// (`formatSourceSnippets`): at most `max_snippets`, of 7 lines each, a line cut to 240
/// characters and redacted, the frame's line marked `>`. Empty when no resolved frame has
/// its source.
pub fn format_source_snippets(frames: &[ResolvedStackFrame], max_snippets: usize) -> String {
    let max_snippets = max_snippets.clamp(1, 10);
    let max_lines = DEFAULT_MAX_SNIPPET_LINES;
    let max_line_length = DEFAULT_MAX_SNIPPET_LINE_LENGTH;
    let with_snippets: Vec<&ResolvedStackFrame> = frames
        .iter()
        .filter(|frame| {
            frame.resolved
                && frame
                    .original_file_name
                    .as_deref()
                    .is_some_and(|name| !name.is_empty())
                && frame
                    .source_code_snippet
                    .as_ref()
                    .is_some_and(|snippet| !snippet.lines.is_empty())
        })
        .collect();
    let in_app_first = with_snippets
        .iter()
        .filter(|frame| frame.in_app)
        .chain(with_snippets.iter().filter(|frame| !frame.in_app));
    let mut sections: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for frame in in_app_first {
        if sections.len() >= max_snippets {
            break;
        }
        let (Some(file), Some(snippet)) = (
            frame.original_file_name.as_deref(),
            frame.source_code_snippet.as_ref(),
        ) else {
            continue;
        };
        if !seen.insert(format!(
            "{file}:{}",
            frame.original_line_number.unwrap_or(0)
        )) {
            continue;
        }
        let line = frame
            .original_line_number
            .filter(|line| *line > 0)
            .unwrap_or(snippet.highlight_line);
        let function_name = frame
            .original_function_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&frame.function_name);
        let heading = if !function_name.is_empty() && function_name != "<anonymous>" {
            format!("{file}:{line} ({function_name})")
        } else {
            format!("{file}:{line}")
        };
        let rendered: Vec<String> = snippet
            .lines
            .iter()
            .take(max_lines)
            .enumerate()
            .map(|(offset, raw)| {
                let line_number = snippet.start_line as usize + offset;
                let marker = if line_number == snippet.highlight_line as usize {
                    ">"
                } else {
                    " "
                };
                format!(
                    "{marker} {line_number} | {}",
                    redact(&clip(raw, max_line_length))
                )
            })
            .collect();
        sections.push(format!("{heading}\n{}", rendered.join("\n")));
    }
    sections.join("\n\n")
}

/// The first resolved frames as the Runner is handed them (`resolvedFrames`): each name and
/// path redacted, at most `max` of them.
pub fn resolved_frames_json(frames: &[ResolvedStackFrame], max: usize) -> Vec<Value> {
    frames
        .iter()
        .take(max)
        .map(|frame| {
            let mut out = Map::new();
            out.insert("functionName".into(), json!(redact(&frame.function_name)));
            out.insert("fileName".into(), json!(redact(&frame.file_name)));
            out.insert("lineNumber".into(), json!(frame.line_number));
            if let Some(column) = frame.column_number {
                out.insert("columnNumber".into(), json!(column));
            }
            out.insert("inApp".into(), json!(frame.in_app));
            out.insert("resolved".into(), json!(frame.resolved));
            if let Some(name) = &frame.original_file_name {
                out.insert("originalFileName".into(), json!(redact(name)));
            }
            if let Some(line) = frame.original_line_number {
                out.insert("originalLineNumber".into(), json!(line));
            }
            if let Some(column) = frame.original_column_number {
                out.insert("originalColumnNumber".into(), json!(column));
            }
            if let Some(name) = &frame.original_function_name {
                out.insert("originalFunctionName".into(), json!(redact(name)));
            }
            if let Some(snippet) = &frame.source_code_snippet {
                out.insert("sourceCodeSnippet".into(), json!(snippet));
            }
            Value::Object(out)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUNDLE: &str = "https://app.example.com/assets/main.abc123.js";

    #[tokio::test]
    async fn a_batch_is_told_in_its_order_as_reported_when_nothing_resolves_it() {
        let project_id = Uuid::new_v4();
        let traces = [
            "TypeError: a\n    at e (https://app.example.com/assets/main.abc123.js:1:48219)",
            "Error: b\n    at run (/app/src/b.ts:2:3)",
            "",
        ];
        let inputs: Vec<EnrichInput<'_>> = traces
            .iter()
            .map(|stack_trace| EnrichInput {
                project_id,
                service_id: None,
                service_version: Some("1.0.0"),
                fallback_service_version: None,
                stack_trace,
                include_snippets: false,
            })
            .collect();
        let told = enrich_batch(None, &inputs, 1024).await;
        assert_eq!(told.len(), traces.len());
        for (told, trace) in told.iter().zip(traces) {
            assert!(!told.is_resolved());
            assert!(!told.timed_out);
            assert_eq!(
                told.enriched_stack_trace,
                enrich(
                    None,
                    EnrichInput {
                        project_id,
                        service_id: None,
                        service_version: None,
                        fallback_service_version: None,
                        stack_trace: trace,
                        include_snippets: false,
                    },
                    1024
                )
                .await
                .enriched_stack_trace
            );
        }
        assert!(enrich_batch(None, &[], 1024).await.is_empty());
        let timed_out = reported(traces[1], true);
        assert!(timed_out.timed_out && !timed_out.is_resolved());
        assert_eq!(timed_out.frames.len(), 1);
    }

    fn minified(
        file_name: &str,
        line_number: u32,
        column_number: Option<u32>,
    ) -> MinifiedStackFrame {
        MinifiedStackFrame {
            function_name: "e.minified".to_string(),
            file_name: file_name.to_string(),
            line_number,
            column_number,
            in_app: true,
        }
    }

    fn snippet(start_line: u32, highlight_line: u32, lines: &[&str]) -> SourceCodeSnippet {
        SourceCodeSnippet {
            start_line,
            highlight_line,
            lines: lines.iter().map(ToString::to_string).collect(),
        }
    }

    fn resolved(
        file: &str,
        line: u32,
        function: &str,
        in_app: bool,
        source: Option<SourceCodeSnippet>,
    ) -> ResolvedStackFrame {
        ResolvedStackFrame {
            resolved: true,
            in_app,
            original_file_name: Some(file.to_string()),
            original_line_number: Some(line),
            original_column_number: Some(17),
            original_function_name: Some(function.to_string()),
            source_code_snippet: source,
            ..ResolvedStackFrame::unresolved(&minified(BUNDLE, 1, Some(46)))
        }
    }

    #[test]
    fn a_scripts_frame_is_looked_up_and_another_languages_never_is() {
        assert!(is_source_map_candidate(&minified(BUNDLE, 1, Some(46))));
        assert!(is_source_map_candidate(&minified("src/app.TSX", 3, None)));
        // A bundle's address with no extension.
        assert!(is_source_map_candidate(&minified(
            "https://cdn.example.com/bundle",
            1,
            None
        )));
        assert!(!is_source_map_candidate(&minified("bundle", 1, None)));
        assert!(!is_source_map_candidate(&minified(
            "/app/worker.py",
            12,
            None
        )));
        assert!(!is_source_map_candidate(&minified("main.go", 7, None)));
        // No file, or no line.
        assert!(!is_source_map_candidate(&minified("", 1, None)));
        assert!(!is_source_map_candidate(&minified(BUNDLE, 0, Some(46))));
    }

    #[test]
    fn the_release_last_seen_in_is_tried_first_and_each_once() {
        assert_eq!(
            release_candidates(Some(" 1.2.3 "), Some("1.2.0")),
            ["1.2.3", "1.2.0"]
        );
        assert_eq!(release_candidates(Some("1.2.3"), Some("1.2.3")), ["1.2.3"]);
        assert_eq!(release_candidates(Some(""), Some("1.2.0")), ["1.2.0"]);
        assert!(release_candidates(None, Some("  ")).is_empty());
    }

    #[test]
    fn a_v8_trace_is_read_into_its_frames() {
        let frames = parse_stack_trace_frames(&format!(
            "TypeError: boom\n    at e.minified ({BUNDLE}:1:46)\n    at t ({BUNDLE}:1:21)"
        ));
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames.first().map(|frame| frame.file_name.as_str()),
            Some(BUNDLE)
        );
        assert_eq!(frames.first().map(|frame| frame.line_number), Some(1));
        assert_eq!(
            frames.first().and_then(|frame| frame.column_number),
            Some(46)
        );
        assert!(parse_stack_trace_frames("  ").is_empty());
    }

    #[test]
    fn a_resolved_trace_is_written_again_below_its_message() {
        let raw = format!(
            "TypeError: boom\nwhile saving\n    at e.minified ({BUNDLE}:1:46)\n    at x (vendor.js:2:3)"
        );
        let mut vendor = ResolvedStackFrame::unresolved(&minified("vendor.js", 2, Some(3)));
        vendor.function_name = "x".to_string();
        let frames = [resolved("src/greet.ts", 6, "onSelect", true, None), vendor];
        assert_eq!(
            format_enriched_stack_trace(&raw, &frames),
            "TypeError: boom\nwhile saving\n    at onSelect (src/greet.ts:6:17)\n    at x (vendor.js:2:3)"
        );
    }

    #[test]
    fn a_trace_nothing_resolved_in_is_kept_as_it_was() {
        let raw = format!("TypeError: boom\n    at e.minified ({BUNDLE}:1:46)");
        let frames = [ResolvedStackFrame::unresolved(&minified(
            BUNDLE,
            1,
            Some(46),
        ))];
        assert_eq!(format_enriched_stack_trace(&raw, &frames), raw);
        // With no raw trace, the frames as V8 writes them.
        assert_eq!(
            format_enriched_stack_trace("", &frames),
            format!("    at e.minified ({BUNDLE}:1:46)")
        );
    }

    #[test]
    fn a_frame_is_written_as_v8_writes_it() {
        let mut anonymous = resolved("src/greet.ts", 6, "<anonymous>", true, None);
        assert_eq!(frame_line(&anonymous), "    at src/greet.ts:6:17");
        anonymous.original_function_name = None;
        anonymous.function_name = String::new();
        assert_eq!(frame_line(&anonymous), "    at src/greet.ts:6:17");
        let mut nowhere = ResolvedStackFrame::unresolved(&minified("", 0, None));
        nowhere.function_name = "<anonymous>".to_string();
        assert_eq!(frame_line(&nowhere), "    at <anonymous>");
        nowhere.function_name = String::new();
        assert_eq!(frame_line(&nowhere), "");
    }

    #[test]
    fn the_source_of_the_applications_frames_is_shown_first_and_each_place_once() {
        let library = resolved(
            "node_modules/lodash/index.js",
            40,
            "map",
            false,
            Some(snippet(39, 40, &["function map() {", "  return x;", "}"])),
        );
        let own = resolved(
            "src/greet.ts",
            6,
            "onSelect",
            true,
            Some(snippet(
                5,
                6,
                &[
                    "",
                    "export function onSelect(item) {",
                    "  return greet(item.owner);",
                ],
            )),
        );
        let unresolved = ResolvedStackFrame::unresolved(&minified(BUNDLE, 1, Some(46)));
        let frames = [library.clone(), own.clone(), own, unresolved];
        assert_eq!(
            format_source_snippets(&frames, 3),
            "src/greet.ts:6 (onSelect)\n  5 | \n> 6 | export function onSelect(item) {\n  7 |   return greet(item.owner);\n\nnode_modules/lodash/index.js:40 (map)\n  39 | function map() {\n> 40 |   return x;\n  41 | }"
        );
        assert_eq!(
            format_source_snippets(&frames, 1),
            "src/greet.ts:6 (onSelect)\n  5 | \n> 6 | export function onSelect(item) {\n  7 |   return greet(item.owner);"
        );
        assert_eq!(
            format_source_snippets(std::slice::from_ref(&library), 0)
                .lines()
                .count(),
            4
        );
        let no_source = resolved("src/greet.ts", 6, "onSelect", true, None);
        assert_eq!(format_source_snippets(&[no_source], 3), "");
    }

    #[test]
    fn a_line_of_source_is_cut_and_its_secrets_hidden() {
        let long = "y".repeat(300);
        let frames = [resolved(
            "src/keys.ts",
            2,
            "load",
            true,
            Some(snippet(
                1,
                2,
                &["const key = 'AKIAIOSFODNN7EXAMPLE';", &long],
            )),
        )];
        let shown = format_source_snippets(&frames, 3);
        assert!(shown.contains("[redacted-aws-key]"), "{shown}");
        assert!(!shown.contains("AKIAIOSFODNN7EXAMPLE"), "{shown}");
        assert!(
            shown.contains(&format!("> 2 | {}...", "y".repeat(240))),
            "{shown}"
        );
        // A snippet kept on a frame is held to seven lines, cut and redacted the same way.
        let kept = bound_snippet(snippet(
            1,
            2,
            &[
                "const key = 'AKIAIOSFODNN7EXAMPLE';",
                &long,
                "3",
                "4",
                "5",
                "6",
                "7",
                "8",
            ],
        ))
        .map(|snippet| snippet.lines)
        .unwrap_or_default();
        assert_eq!(kept.len(), 7);
        assert_eq!(
            kept.first().map(String::as_str),
            Some("const key = '[redacted-aws-key]';")
        );
        assert_eq!(
            kept.get(1).cloned(),
            Some(format!("{}...", "y".repeat(240)))
        );
        assert_eq!(bound_snippet(snippet(1, 1, &[])), None);
    }

    #[test]
    fn a_resolved_frames_path_loses_its_bundlers_scheme_query_and_hash() {
        let mut frame = resolved(
            "webpack://my-app/./src/greet.ts?v=2#top",
            6,
            "onSelect",
            true,
            None,
        );
        frame.source_code_snippet = Some(snippet(5, 6, &["a"]));
        let cleaned = clean_frame(frame.clone(), false);
        assert_eq!(cleaned.original_file_name.as_deref(), Some("src/greet.ts"));
        assert_eq!(cleaned.source_code_snippet, None);
        assert!(clean_frame(frame, true).source_code_snippet.is_some());
        assert_eq!(strip_query_and_hash(" a/b.js?x=1#y "), "a/b.js");
    }

    #[test]
    fn a_browser_frame_is_told_from_a_message() {
        assert!(is_browser_frame(
            "onSelect@https://app.example.com/main.js:1:46"
        ));
        // A name before the `@` is needed.
        assert!(!is_browser_frame("@webpack:///src/a.js:1:2"));
        assert!(is_browser_frame("f@[native code]"));
        assert!(!is_browser_frame("Error: mail me at ada@example.com"));
        assert_eq!(
            leading_header_lines(
                "TypeError: boom\n\n  details  \nonSelect@https://a.b/main.js:1:2\nlater"
            ),
            ["TypeError: boom", "  details"]
        );
    }

    #[tokio::test]
    async fn a_trace_is_told_as_it_was_with_nothing_to_resolve_it_through() {
        let stack_trace = format!("TypeError: boom\n    at e.minified ({BUNDLE}:1:46)");
        let input = EnrichInput {
            project_id: Uuid::nil(),
            service_id: Some("2f1d9a9e-1111-4111-8111-111111111111"),
            service_version: Some("1.2.3"),
            fallback_service_version: None,
            stack_trace: &stack_trace,
            include_snippets: true,
        };
        // No pool to read maps from.
        let told = enrich(None, input, 1024).await;
        assert!(!told.is_resolved());
        assert!(!told.timed_out);
        assert_eq!(told.enriched_stack_trace, stack_trace);
        assert_eq!(told.frames.len(), 1);
    }

    #[test]
    fn resolved_frames_are_handed_to_the_runner_with_their_names_redacted() {
        let mut frame = resolved(
            "src/AKIAIOSFODNN7EXAMPLE.ts",
            6,
            "onSelect",
            true,
            Some(snippet(5, 6, &["a"])),
        );
        frame.column_number = None;
        let handed = resolved_frames_json(&[frame.clone(), frame], 1);
        assert_eq!(handed.len(), 1);
        let first = handed.first().cloned().unwrap_or_default();
        assert_eq!(
            first["originalFileName"],
            json!("src/[redacted-aws-key].ts")
        );
        assert_eq!(first["originalLineNumber"], json!(6));
        assert_eq!(first["originalColumnNumber"], json!(17));
        assert_eq!(first["originalFunctionName"], json!("onSelect"));
        assert_eq!(first["resolved"], json!(true));
        assert_eq!(first["sourceCodeSnippet"]["highlightLine"], json!(6));
        assert!(first.get("columnNumber").is_none());
    }
}
