//! Source Map v3 resolution of minified stack frames (Node's `SourceMapResolver.ts` and
//! `TelemetrySourceMapService.resolveFramesForService`, #14251).
//!
//! Resolves minified JavaScript/TypeScript/symbol-mapped exception stack frames against
//! uploaded source maps in PostgreSQL (`TelemetrySourceMap` + `TelemetrySourceMapContent`,
//! compressed with Brotli), enforcing the per-request byte budget
//! (`SOURCE_MAP_MAX_BYTES_PER_RESOLVE`). Shared by the Dashboard's
//! `POST /telemetry/exceptions/resolve-stack-trace` (`ou-analytics-api`, which also holds the
//! caller to their `ExceptionItemV3` read scope) and what OneUptime AI and Code are told of an
//! exception.

use ou_config::{js_json, EnvSource};
use ou_model_hooks::telemetry_source_map::{
    hold_source_map_values, inflate_source_map_brotli, MAX_SOURCE_MAP_SIZE_IN_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Maximum stack frames accepted in a single resolve-stack-trace request
/// (`MAX_FRAMES_PER_RESOLVE_REQUEST`): well above anything a runtime produces, so it never
/// refuses a real trace; it only keeps a request from asking for work of a length of its own.
pub const MAX_FRAMES_PER_RESOLVE_REQUEST: usize = 10_000;
/// The most frames one resolve resolves (`MAX_FRAMES_TO_RESOLVE`): the frames past it are
/// handed back as they came, so the answer always has one frame for each frame asked about.
pub const MAX_FRAMES_TO_RESOLVE: usize = 500;
/// `SOURCE_MAP_MAX_BYTES_PER_RESOLVE`'s default: how many bytes of a release's maps one resolve
/// may read (512 MiB, Node's `SourceMapMaxBytesPerResolve`).
pub const DEFAULT_MAX_BYTES_PER_RESOLVE: usize = 512 * 1024 * 1024;

/// `SOURCE_MAP_MAX_BYTES_PER_RESOLVE` as this server is set: a whole number of 1 or more, else
/// [`DEFAULT_MAX_BYTES_PER_RESOLVE`] (Node's `parsePositiveIntegerFromEnv`). The Dashboard's
/// resolves and what OneUptime AI and Code are told of an exception read the same budget.
pub fn max_bytes_per_resolve() -> usize {
    let env = EnvSource::from_process_env().unwrap_or_default();
    max_bytes_per_resolve_from_env(&env)
}

/// Reads `SOURCE_MAP_MAX_BYTES_PER_RESOLVE` from `env` ([`max_bytes_per_resolve`]).
pub fn max_bytes_per_resolve_from_env(env: &EnvSource) -> usize {
    max_bytes_per_resolve_of(env.get("SOURCE_MAP_MAX_BYTES_PER_RESOLVE"))
}

/// The budget `value` sets ([`max_bytes_per_resolve`]).
pub fn max_bytes_per_resolve_of(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|bytes| *bytes > 0)
        .unwrap_or(DEFAULT_MAX_BYTES_PER_RESOLVE)
}

/// Held while a map is read: a process reads one at a time, however many resolves are under way
/// (`SourceMapCache`). Read, a map takes several times the room its text does.
static READING: Mutex<()> = Mutex::const_new(());

/// Lines of context shown on each side of the resolved line (`SNIPPET_CONTEXT_LINES`).
const SNIPPET_CONTEXT_LINES: usize = 3;
/// A line of a snippet longer than this is cut, and ends in `…` (`MAX_SNIPPET_LINE_LENGTH`): it
/// is generated content that leaked into `sourcesContent`, not source a person wrote.
const MAX_SNIPPET_LINE_LENGTH: usize = 512;

/// One minified stack frame from the request payload (`MinifiedStackFrame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MinifiedStackFrame {
    /// Minified function name.
    pub function_name: String,
    /// Minified file URL or bundle path.
    pub file_name: String,
    /// 1-based generated line number.
    pub line_number: u32,
    /// Optional 0-based or 1-based generated column number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_number: Option<u32>,
    /// Whether this frame belongs to the user's application code.
    pub in_app: bool,
}

/// Surrounding source code lines extracted from `sourcesContent` (`SourceCodeSnippet`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCodeSnippet {
    /// 1-based line number of `lines[0]`.
    pub start_line: u32,
    /// Context lines in file order.
    pub lines: Vec<String>,
    /// 1-based line number of the resolved frame.
    pub highlight_line: u32,
}

/// One resolved (or left-as-minified) stack frame (`ResolvedStackFrame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedStackFrame {
    /// Minified function name.
    pub function_name: String,
    /// Minified file URL or bundle path.
    pub file_name: String,
    /// 1-based generated line number.
    pub line_number: u32,
    /// Optional generated column number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_number: Option<u32>,
    /// Whether this frame belongs to application code.
    pub in_app: bool,
    /// `true` when resolved via a matching source map.
    pub resolved: bool,
    /// Resolved original source path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_file_name: Option<String>,
    /// Resolved 1-based original line number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_line_number: Option<u32>,
    /// Resolved 0-based original column number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_column_number: Option<u32>,
    /// Resolved original symbol/function name, if mapped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_function_name: Option<String>,
    /// Surrounding source lines when `sourcesContent` is embedded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_code_snippet: Option<SourceCodeSnippet>,
}

impl ResolvedStackFrame {
    /// `frame` as it came, resolved through no map.
    pub fn unresolved(frame: &MinifiedStackFrame) -> Self {
        Self {
            function_name: frame.function_name.clone(),
            file_name: frame.file_name.clone(),
            line_number: frame.line_number,
            column_number: frame.column_number,
            in_app: frame.in_app,
            resolved: false,
            original_file_name: None,
            original_line_number: None,
            original_column_number: None,
            original_function_name: None,
            source_code_snippet: None,
        }
    }
}

/// Wire response payload for `POST /telemetry/exceptions/resolve-stack-trace`
/// (`ResolveStackTraceResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveStackTraceResult {
    /// Resolved frames in the caller's original order.
    pub frames: Vec<ResolvedStackFrame>,
    /// Number of frames resolved through a source map.
    pub resolved_count: usize,
    /// Total distinct source maps found for `(serviceId, serviceVersion)`.
    pub source_map_count: usize,
    /// Number of matching source maps skipped due to the byte budget.
    pub source_maps_skipped_for_size: usize,
}

/// Sanitizes an untrusted JSON frames array into [`MinifiedStackFrame`] entries
/// (`SourceMapResolver.sanitizeMinifiedStackFrames`).
pub fn sanitize_minified_stack_frames(items: &[Value]) -> Vec<MinifiedStackFrame> {
    let mut frames = Vec::with_capacity(items.len());
    for item in items {
        let Some(raw) = item.as_object() else {
            continue;
        };
        let function_name = raw
            .get("functionName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let file_name = raw
            .get("fileName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let line_number = raw
            .get("lineNumber")
            .and_then(|v| {
                v.as_u64().and_then(|u| u32::try_from(u).ok()).or_else(|| {
                    v.as_f64()
                        .filter(|f| f.is_finite() && *f >= 0.0 && *f <= f64::from(u32::MAX))
                        .map(|f| f as u32)
                })
            })
            .unwrap_or(0);
        let column_number = raw.get("columnNumber").and_then(|v| {
            v.as_u64().and_then(|u| u32::try_from(u).ok()).or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0 && *f <= f64::from(u32::MAX))
                    .map(|f| f as u32)
            })
        });
        let in_app = raw.get("inApp").and_then(Value::as_bool).unwrap_or(false);
        frames.push(MinifiedStackFrame {
            function_name,
            file_name,
            line_number,
            column_number,
            in_app,
        });
    }
    frames
}

/// Normalizes a bundle path or stack frame URL for suffix matching
/// (`SourceMapResolver.normalizePath`).
pub fn normalize_path(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    if let Some(scheme_pos) = s.find("://") {
        let scheme = &s[..scheme_pos];
        let valid_scheme = !scheme.is_empty()
            && scheme.bytes().enumerate().all(|(i, b)| {
                if i == 0 {
                    b.is_ascii_alphabetic()
                } else {
                    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
                }
            });
        if valid_scheme {
            let after_scheme = &s[scheme_pos + 3..];
            s = match after_scheme.find('/') {
                Some(slash) => after_scheme[slash..].to_string(),
                None => String::new(),
            };
        }
    }
    if let Some(q) = s.find('?') {
        s.truncate(q);
    }
    if let Some(h) = s.find('#') {
        s.truncate(h);
    }
    let trimmed = s.trim_start_matches('/');
    trimmed.to_string()
}

/// An original source path without its bundler's scheme and the `./` and `../` before it
/// (`SourceMapResolver.cleanSourcePath`): `webpack://my-app/./src/foo.ts` is `src/foo.ts`. A path
/// that would be left empty is kept as it was.
pub fn clean_source_path(source_path: &str) -> String {
    let mut cleaned = source_path;
    if let Some(scheme_end) = url_scheme_length(cleaned) {
        let after_scheme = &cleaned[scheme_end..];
        cleaned = match after_scheme.find('/') {
            Some(slash) => &after_scheme[slash + 1..],
            None => "",
        };
    }
    loop {
        if let Some(rest) = cleaned.strip_prefix("./") {
            cleaned = rest;
        } else if let Some(rest) = cleaned.strip_prefix("../") {
            cleaned = rest;
        } else {
            break;
        }
    }
    if cleaned.is_empty() {
        source_path.to_string()
    } else {
        cleaned.to_string()
    }
}

/// How long `text`'s leading `scheme://` is, as `^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/` matches it.
fn url_scheme_length(text: &str) -> Option<usize> {
    let scheme_end = text.find("://")?;
    let scheme = &text[..scheme_end];
    let is_scheme = scheme.bytes().enumerate().all(|(index, byte)| {
        if index == 0 {
            byte.is_ascii_alphabetic()
        } else {
            byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')
        }
    });
    (!scheme.is_empty() && is_scheme).then_some(scheme_end + 3)
}

/// Whether a frame can be resolved at all: it names its file and a line
/// (`SourceMapResolver.canResolve`).
pub fn can_resolve(frame: &MinifiedStackFrame) -> bool {
    !frame.file_name.is_empty() && frame.line_number >= 1
}

/// How well a bundle's path matches a frame's file, both normalized: how many segments they end
/// in alike, the file's name first, and more than that when they are the same path. A bundle's
/// path may name its map. Nothing is copied: a release has thousands of maps, and each is
/// compared with the file of each frame.
pub fn score_bundle_match(bundle_path: &str, frame_file: &str) -> usize {
    let bundle = bundle_path.strip_suffix(".map").unwrap_or(bundle_path);
    let segments = bundle.rsplit('/').filter(|segment| !segment.is_empty());
    let mut rest = frame_file.trim_end_matches('/');
    let mut matched = 0;
    for segment in segments {
        let Some(before) = rest.strip_suffix(segment) else {
            break;
        };
        if !before.is_empty() && !before.ends_with('/') {
            break;
        }
        matched += 1;
        rest = before.trim_end_matches('/');
    }
    if matched > 0 && bundle == frame_file {
        10_000 + matched
    } else {
        matched
    }
}

// ============================================================================
// Pure-Rust Source Map v3 VLQ Parser & Lookup
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct MappingSegment {
    /// 0-based.
    gen_line: u32,
    gen_col: u32,
    source_idx: Option<u32>,
    orig_line: u32,
    orig_col: u32,
    name_idx: Option<u32>,
}

/// Parsed Source Map v3 bundle supporting both standard `"mappings"` and indexed `"sections"`.
#[derive(Debug, Clone)]
pub struct ParsedSourceMap {
    /// Normalized bundle path.
    pub normalized_path: String,
    sources: Vec<String>,
    sources_content: Vec<Option<String>>,
    names: Vec<String>,
    /// By generated line and column.
    segments: Vec<MappingSegment>,
}

fn base64_vlq_digit(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_vlq_i64(bytes: &[u8], pos: &mut usize) -> Option<i64> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        let &byte = bytes.get(*pos)?;
        *pos += 1;
        let digit = u64::from(base64_vlq_digit(byte)?);
        let continuation = (digit & 32) != 0;
        let value_bits = digit & 31;
        if shift >= 60 {
            return None;
        }
        result |= value_bits << shift;
        shift += 5;
        if !continuation {
            break;
        }
    }
    let is_neg = (result & 1) != 0;
    let magnitude = (result >> 1) as i64;
    Some(if is_neg { -magnitude } else { magnitude })
}

fn parse_mappings_into(
    mappings: &str,
    line_offset: usize,
    col_offset: u32,
    source_offset: u32,
    name_offset: u32,
    segments: &mut Vec<MappingSegment>,
) {
    let mut prev_src: i64 = 0;
    let mut prev_orig_line: i64 = 0;
    let mut prev_orig_col: i64 = 0;
    let mut prev_name: i64 = 0;

    for (index, raw_line) in mappings.split(';').enumerate() {
        // A stack trace names no line further down.
        let Some(gen_line) = line_offset
            .checked_add(index)
            .and_then(|line| u32::try_from(line).ok())
        else {
            break;
        };
        let mut prev_gen_col: i64 = 0;
        let base_col = if index == 0 { col_offset } else { 0 };
        for raw_seg in raw_line.split(',') {
            if raw_seg.is_empty() {
                continue;
            }
            let bytes = raw_seg.as_bytes();
            let mut pos = 0;
            let Some(d_gen_col) = decode_vlq_i64(bytes, &mut pos) else {
                continue;
            };
            prev_gen_col = prev_gen_col.saturating_add(d_gen_col);
            let gen_col = u32::try_from(prev_gen_col.max(0))
                .unwrap_or(0)
                .saturating_add(base_col);

            if pos >= bytes.len() {
                segments.push(MappingSegment {
                    gen_line,
                    gen_col,
                    source_idx: None,
                    orig_line: 0,
                    orig_col: 0,
                    name_idx: None,
                });
                continue;
            }

            let (Some(d_src), Some(d_orig_line), Some(d_orig_col)) = (
                decode_vlq_i64(bytes, &mut pos),
                decode_vlq_i64(bytes, &mut pos),
                decode_vlq_i64(bytes, &mut pos),
            ) else {
                continue;
            };
            prev_src = prev_src.saturating_add(d_src);
            prev_orig_line = prev_orig_line.saturating_add(d_orig_line);
            prev_orig_col = prev_orig_col.saturating_add(d_orig_col);

            let name_idx = if pos < bytes.len() {
                if let Some(d_name) = decode_vlq_i64(bytes, &mut pos) {
                    prev_name = prev_name.saturating_add(d_name);
                    u32::try_from(prev_name)
                        .ok()
                        .map(|n| n.saturating_add(name_offset))
                } else {
                    None
                }
            } else {
                None
            };

            let source_idx = u32::try_from(prev_src)
                .ok()
                .map(|s| s.saturating_add(source_offset));
            let orig_line = u32::try_from(prev_orig_line.max(0)).unwrap_or(0);
            let orig_col = u32::try_from(prev_orig_col.max(0)).unwrap_or(0);

            segments.push(MappingSegment {
                gen_line,
                gen_col,
                source_idx,
                orig_line,
                orig_col,
                name_idx,
            });
        }
    }
}

fn join_source_root(source_root: &str, source: &str) -> String {
    let root = source_root.trim();
    if root.is_empty() || source.starts_with("http://") || source.starts_with("https://") {
        return source.to_string();
    }
    format!(
        "{}/{}",
        root.trim_end_matches('/'),
        source.trim_start_matches('/')
    )
}

/// Parses a Source Map v3 JSON string (standard or indexed `sections` format).
pub fn parse_source_map(bundle_path: &str, content: &str) -> Option<ParsedSourceMap> {
    // One that was stored before uploads were held to this.
    hold_source_map_values(content).ok()?;
    let root: Value = js_json::from_str(content).ok()?;
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(3) {
        return None;
    }

    let mut sources: Vec<String> = Vec::new();
    let mut sources_content: Vec<Option<String>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut segments: Vec<MappingSegment> = Vec::new();

    if let Some(sections) = obj.get("sections").and_then(Value::as_array) {
        for section in sections {
            let Some(sec_obj) = section.as_object() else {
                continue;
            };
            let line_offset = sec_obj
                .get("offset")
                .and_then(|o| o.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let col_offset = sec_obj
                .get("offset")
                .and_then(|o| o.get("column"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let Some(map_obj) = sec_obj.get("map").and_then(Value::as_object) else {
                continue;
            };
            let src_offset = sources.len() as u32;
            let name_offset = names.len() as u32;
            ingest_map_object(
                map_obj,
                line_offset,
                col_offset,
                src_offset,
                name_offset,
                &mut sources,
                &mut sources_content,
                &mut names,
                &mut segments,
            );
        }
    } else if obj.get("mappings").and_then(Value::as_str).is_some() {
        ingest_map_object(
            obj,
            0,
            0,
            0,
            0,
            &mut sources,
            &mut sources_content,
            &mut names,
            &mut segments,
        );
    } else {
        return None;
    }

    segments.sort_by_key(|segment| (segment.gen_line, segment.gen_col));
    Some(ParsedSourceMap {
        normalized_path: normalize_path(bundle_path),
        sources,
        sources_content,
        names,
        segments,
    })
}

#[allow(clippy::too_many_arguments)]
fn ingest_map_object(
    map_obj: &Map<String, Value>,
    line_offset: usize,
    col_offset: u32,
    source_offset: u32,
    name_offset: u32,
    sources: &mut Vec<String>,
    sources_content: &mut Vec<Option<String>>,
    names: &mut Vec<String>,
    segments: &mut Vec<MappingSegment>,
) {
    let source_root = map_obj
        .get("sourceRoot")
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw_sources = map_obj
        .get("sources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let raw_contents = map_obj
        .get("sourcesContent")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for (idx, s) in raw_sources.iter().enumerate() {
        let src = s.as_str().unwrap_or("");
        sources.push(join_source_root(source_root, src));
        let sc = raw_contents
            .get(idx)
            .and_then(Value::as_str)
            .map(ToString::to_string);
        sources_content.push(sc);
    }
    if let Some(raw_names) = map_obj.get("names").and_then(Value::as_array) {
        for n in raw_names {
            names.push(n.as_str().unwrap_or("").to_string());
        }
    }
    if let Some(mappings) = map_obj.get("mappings").and_then(Value::as_str) {
        parse_mappings_into(
            mappings,
            line_offset,
            col_offset,
            source_offset,
            name_offset,
            segments,
        );
    }
}

fn extract_source_snippet(content: &str, highlight_line_1based: u32) -> Option<SourceCodeSnippet> {
    let idx = (highlight_line_1based as usize).checked_sub(1)?;
    let start_idx = idx.saturating_sub(SNIPPET_CONTEXT_LINES);
    let lines: Vec<String> = content
        .split('\n')
        .skip(start_idx)
        .take(idx - start_idx + 1 + SNIPPET_CONTEXT_LINES)
        .map(|line| {
            let line = line.trim_end_matches('\r');
            // UTF-16 units, as Node measures a string.
            let mut units = line.encode_utf16();
            let kept: Vec<u16> = units.by_ref().take(MAX_SNIPPET_LINE_LENGTH).collect();
            if units.next().is_some() {
                format!("{}…", String::from_utf16_lossy(&kept))
            } else {
                line.to_string()
            }
        })
        .collect();
    // The source ends before the line.
    if lines.len() <= idx - start_idx {
        return None;
    }
    Some(SourceCodeSnippet {
        start_line: (start_idx + 1) as u32,
        lines,
        highlight_line: highlight_line_1based,
    })
}

impl ParsedSourceMap {
    /// The frame resolved through this map (`SourceMapResolver.resolveFrameIn`): the mapping at
    /// its 1-based line and the greatest column at or before its own, which a stack trace
    /// counts from 1 and a map from 0 - a frame with no column is looked up at the line's
    /// start. None when the map holds no mapping there, or one to no source.
    ///
    /// The original column is counted from 1, as the frame's is. A frame that maps back to
    /// source is the application's own unless that source is in `node_modules/` (bundled
    /// dependencies keep their path in the map).
    pub fn resolve_frame(&self, frame: &MinifiedStackFrame) -> Option<ResolvedStackFrame> {
        if !can_resolve(frame) {
            return None;
        }
        let gen_line = frame.line_number.checked_sub(1)?;
        let target_col = frame.column_number.unwrap_or(1).saturating_sub(1);
        // Greatest lower bound on `gen_col <= target_col`: none before the line's first mapping.
        let after = self
            .segments
            .partition_point(|s| (s.gen_line, s.gen_col) <= (gen_line, target_col));
        let seg = self.segments.get(after.checked_sub(1)?)?;
        if seg.gen_line != gen_line {
            return None;
        }
        let src_idx = seg.source_idx? as usize;
        let source = self.sources.get(src_idx)?;
        if source.is_empty() {
            return None;
        }
        let orig_file = clean_source_path(source);
        let orig_line_1based = seg.orig_line.saturating_add(1);
        let orig_func = seg
            .name_idx
            .and_then(|ni| self.names.get(ni as usize))
            .filter(|s| !s.is_empty())
            .cloned();
        let snippet = self
            .sources_content
            .get(src_idx)
            .and_then(|opt| opt.as_deref())
            .filter(|src| !src.is_empty())
            .and_then(|src| extract_source_snippet(src, orig_line_1based));

        Some(ResolvedStackFrame {
            function_name: frame.function_name.clone(),
            file_name: frame.file_name.clone(),
            line_number: frame.line_number,
            column_number: frame.column_number,
            in_app: !orig_file.contains("node_modules/"),
            resolved: true,
            original_file_name: Some(orig_file),
            original_line_number: Some(orig_line_1based),
            original_column_number: Some(seg.orig_col.saturating_add(1)),
            original_function_name: orig_func,
            source_code_snippet: snippet,
        })
    }
}

/// Resolves `frames` against in-memory `ParsedSourceMap` bundles (pure function for unit
/// tests and shared by PostgreSQL-backed resolution).
pub fn resolve_frames_with_maps(
    frames: &[MinifiedStackFrame],
    maps: &[ParsedSourceMap],
) -> Vec<ResolvedStackFrame> {
    let mut results = Vec::with_capacity(frames.len());
    for (index, frame) in frames.iter().enumerate() {
        // Past the budget, or naming no file and line: as it came.
        if index >= MAX_FRAMES_TO_RESOLVE || !can_resolve(frame) {
            results.push(ResolvedStackFrame::unresolved(frame));
            continue;
        }
        let resolved = pick_map(frame, maps.iter().map(|map| map.normalized_path.as_str()))
            .and_then(|(picked, _)| maps[picked].resolve_frame(frame));
        results.push(resolved.unwrap_or_else(|| ResolvedStackFrame::unresolved(frame)));
    }
    results
}

/// Which of the maps of bundles at `normalized_paths` `frame` resolves through: the one whose
/// path shares the most with the frame's file, the first of those that share as much
/// (`SourceMapResolver.pickBundle`). With it, how well it matches.
fn pick_map<'a>(
    frame: &MinifiedStackFrame,
    normalized_paths: impl Iterator<Item = &'a str>,
) -> Option<(usize, usize)> {
    // Without its empty segments, so that a comparison takes no longer than the bundle's path is.
    let file = normalize_path(&frame.file_name);
    let segments: Vec<&str> = file.split('/').filter(|part| !part.is_empty()).collect();
    let file = segments.join("/");
    let mut picked = None;
    let mut best_score = 0;
    for (index, path) in normalized_paths.enumerate() {
        let score = score_bundle_match(path, &file);
        if score > best_score {
            best_score = score;
            picked = Some((index, score));
        }
    }
    picked
}

// ============================================================================
// PostgreSQL Source Map Loader (`TelemetrySourceMapService.resolveFramesForService`)
// ============================================================================

/// A source map as `TelemetrySourceMap` lists it: whose it is, and where its JSON is.
#[derive(Debug, Clone)]
pub struct StoredSourceMap {
    /// Its row.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The service it was uploaded for.
    pub service_id: Uuid,
    /// The release it was uploaded for.
    pub service_version: String,
    /// The bundle it is of.
    pub bundle_path: String,
    /// What its JSON is kept under, once for the service. None for a map uploaded before that,
    /// whose row holds its JSON.
    pub content_hash: Option<String>,
}

/// Why a stored source map could not be read.
#[derive(Debug, Error)]
enum SourceMapReadError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Compression(#[from] std::io::Error),
    #[error("its JSON is not stored")]
    NotStored,
}

impl StoredSourceMap {
    /// The map's JSON. None when it cannot be read, which is logged with the bundle and the
    /// release: the map was uploaded, and only the log says why its frames stay minified.
    pub async fn read(&self, pool: &PgPool) -> Option<String> {
        self.read_json(pool)
            .await
            .inspect_err(|err| self.say_it_cannot_be_read(&err.to_string()))
            .ok()
    }

    async fn read_json(&self, pool: &PgPool) -> Result<String, SourceMapReadError> {
        if let Some(hash) = self.content_hash.as_deref().filter(|hash| !hash.is_empty()) {
            let kept: Option<(Vec<u8>, i32)> = sqlx::query_as(
                r#"SELECT "compressedContent", "sizeInBytes"
                   FROM "TelemetrySourceMapContent"
                   WHERE "projectId" = $1
                     AND "serviceId" = $2
                     AND "contentHash" = $3
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(self.project_id)
            .bind(self.service_id)
            .bind(hash)
            .fetch_optional(pool)
            .await?;
            if let Some((compressed, size_in_bytes)) = kept {
                let size = usize::try_from(size_in_bytes).unwrap_or_default();
                // A map is up to 50 MB of JSON.
                let inflated = tokio::task::spawn_blocking(move || {
                    inflate_source_map_brotli(&compressed, size)
                });
                return Ok(inflated.await.map_err(std::io::Error::from)??);
            }
        }
        let own: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT content FROM "TelemetrySourceMap"
               WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(self.id)
        .bind(self.project_id)
        .fetch_optional(pool)
        .await?;
        own.flatten()
            .filter(|content| !content.is_empty())
            .ok_or(SourceMapReadError::NotStored)
    }

    fn say_it_cannot_be_read(&self, problem: &str) {
        tracing::warn!(
            project_id = %self.project_id,
            service_id = %self.service_id,
            service_version = self.service_version,
            bundle_path = self.bundle_path,
            error = problem,
            "a stored source map cannot be read; the stack frames of its bundle stay minified"
        );
    }
}

/// A map of a release, with what it is chosen by.
struct ListedMap {
    map: StoredSourceMap,
    normalized_path: String,
    size_in_bytes: usize,
}

/// A map that frames of a stack trace resolve through.
struct PickedMap<'a> {
    listed: &'a ListedMap,
    /// How well it matches the frame that it matches best.
    score: usize,
    /// Where its frames stand in the stack trace.
    places: Vec<usize>,
}

/// Resolves `frames` against uploaded source maps in PostgreSQL for
/// `(project_id, service_id, service_version)` (`TelemetrySourceMapService.resolveFramesForService`).
pub async fn resolve_frames_for_service(
    pg_pool: Option<&PgPool>,
    project_id: &str,
    service_id: &str,
    service_version: &str,
    frames: &[MinifiedStackFrame],
    max_bytes_budget: usize,
) -> ResolveStackTraceResult {
    let mut answer = ResolveStackTraceResult {
        frames: frames.iter().map(ResolvedStackFrame::unresolved).collect(),
        resolved_count: 0,
        source_map_count: 0,
        source_maps_skipped_for_size: 0,
    };

    if service_version.trim().is_empty() || frames.is_empty() {
        return answer;
    }
    let Some(pool) = pg_pool else {
        return answer;
    };
    let (Ok(project_uuid), Ok(service_uuid)) = (
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(service_id.trim()),
    ) else {
        return answer;
    };

    let maps = match list_maps(pool, project_uuid, service_uuid, service_version).await {
        Ok(maps) => maps,
        Err(err) => {
            tracing::warn!(
                error = %err,
                service_id,
                service_version,
                "TelemetrySourceMap lookup failed; returning unresolved frames"
            );
            return answer;
        }
    };
    answer.source_map_count = maps.len();

    // One map is read after the other, and let go of before the next: the best match whatever
    // its size, and of the others those that still fit (`SourceMapMaxBytesPerResolve`).
    let mut budget_used: usize = 0;
    for PickedMap { listed, places, .. } in pick_maps(frames, &maps) {
        let used = budget_used.saturating_add(listed.size_in_bytes);
        if budget_used > 0 && used > max_bytes_budget {
            answer.source_maps_skipped_for_size += 1;
            continue;
        }
        budget_used = used;
        let own = places.iter().map(|place| frames[*place].clone()).collect();
        let Some(resolved) = resolve_through(pool, own, &listed.map).await else {
            continue;
        };
        for (place, frame) in places.into_iter().zip(resolved) {
            answer.frames[place] = frame;
        }
    }
    if answer.source_maps_skipped_for_size > 0 {
        tracing::warn!(
            project_id,
            service_id,
            service_version,
            skipped = answer.source_maps_skipped_for_size,
            max_bytes = max_bytes_budget,
            "the source maps of a stack trace are larger than SOURCE_MAP_MAX_BYTES_PER_RESOLVE together; the frames of those that were not read stay minified"
        );
    }
    answer.resolved_count = answer.frames.iter().filter(|frame| frame.resolved).count();
    answer
}

/// The maps of a release, the newest first, and of a bundle that was uploaded twice at the same
/// time the newer one. The list has no end of its own: an upload holds a release to
/// `SOURCE_MAP_MAX_MAPS_PER_RELEASE` bundles, and a resolve holds what it reads to its budget.
async fn list_maps(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    service_version: &str,
) -> Result<Vec<ListedMap>, sqlx::Error> {
    let rows: Vec<(Uuid, String, Option<String>, Option<i32>)> = sqlx::query_as(
        r#"SELECT _id, "bundlePath", "contentHash", "sizeInBytes"
           FROM "TelemetrySourceMap"
           WHERE "projectId" = $1
             AND "serviceId" = $2
             AND "serviceVersion" = $3
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(service_id)
    .bind(service_version)
    .fetch_all(pool)
    .await?;

    let mut seen_paths: HashSet<String> = HashSet::with_capacity(rows.len());
    let mut maps = Vec::with_capacity(rows.len());
    for (id, bundle_path, content_hash, size_in_bytes) in rows {
        let normalized_path = normalize_path(&bundle_path);
        if bundle_path.trim().is_empty() || !seen_paths.insert(normalized_path.clone()) {
            continue;
        }
        maps.push(ListedMap {
            map: StoredSourceMap {
                id,
                project_id,
                service_id,
                service_version: service_version.to_string(),
                bundle_path,
                content_hash,
            },
            normalized_path,
            // A map of an unknown size counts as the largest that there can be.
            size_in_bytes: size_in_bytes
                .and_then(|size| usize::try_from(size).ok())
                .filter(|size| *size > 0)
                .unwrap_or(MAX_SOURCE_MAP_SIZE_IN_BYTES),
        });
    }
    Ok(maps)
}

/// Those of `maps` that `frames` resolve through, each frame through the one picked for it, the
/// best match first and the newer of equals. The others are neither read nor counted, so that
/// they take no other map's place, and a frame whose own map is not read is not looked up in the
/// map of another bundle.
fn pick_maps<'a>(frames: &[MinifiedStackFrame], maps: &'a [ListedMap]) -> Vec<PickedMap<'a>> {
    let mut picked: BTreeMap<usize, PickedMap<'a>> = BTreeMap::new();
    for (place, frame) in frames.iter().enumerate().take(MAX_FRAMES_TO_RESOLVE) {
        if !can_resolve(frame) {
            continue;
        }
        let paths = maps.iter().map(|listed| listed.normalized_path.as_str());
        let Some((index, score)) = pick_map(frame, paths) else {
            continue;
        };
        let map = picked.entry(index).or_insert_with(|| PickedMap {
            listed: &maps[index],
            score,
            places: Vec::new(),
        });
        map.score = map.score.max(score);
        map.places.push(place);
    }
    let mut picked: Vec<_> = picked.into_values().collect();
    picked.sort_by_key(|map| Reverse(map.score));
    picked
}

/// `frames` resolved through the stored `map`. None when it cannot be read, which is logged.
async fn resolve_through(
    pool: &PgPool,
    frames: Vec<MinifiedStackFrame>,
    map: &StoredSourceMap,
) -> Option<Vec<ResolvedStackFrame>> {
    let reading = READING.lock().await;
    let content = map.read(pool).await?;
    let bundle_path = map.bundle_path.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        // Kept until the map is let go of, also when nobody waits for its frames any more.
        let _reading = reading;
        parse_source_map(&bundle_path, &content)
            .map(|parsed| resolve_frames_with_maps(&frames, &[parsed]))
    });
    let problem = match resolved.await {
        Ok(Some(resolved)) => return Some(resolved),
        Ok(None) => "its JSON is not a source map".to_string(),
        Err(err) => err.to_string(),
    };
    map.say_it_cannot_be_read(&problem);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use serde_json::json;

    /// What Node's server stored for [`fixture_map`]: its JSON of 337 bytes, compressed by
    /// `zlib.brotliCompress` as `SourceMapStorage.compress` asks for it (quality 5, text mode).
    const STORED_BY_NODE: &str = concat!(
        "G1ABAGRRt+stQay0yId3Qz95p97NccsdsF9d8L+kLXlMK04iSDThwMosW+fl7A1UL4WtQf6CfoXlAkNh",
        "wxssITECTgzTms0XJCwBAzcSp4SlBCUHsZpsgCHl0Z9BwVCmdWFp2tMxQ3dcUpq8J0aWUULLwqIAK6lK",
        "C24QhoPzytKiCq4i0kF5xG6IvjJH6PMDLimGNkgmZCwrZpKTfnl6Ckadb//5b+krmf9lLnP84HsfBJWT",
        "MHH80pApOagybPCat/i6hCUwxjyB4VRg4kPEb4Fd7yJ2mHg7wR8="
    );
    const SIZE_STORED_BY_NODE: i32 = 337;

    /// Node's `FIXTURE_MAP`: a bundle `main.abc123.js` whose generated line 1 maps, by 0-based
    /// column, 0 to `greet` (line 1, column 16), 20 to `name` (line 2, column 8), 45 to
    /// `onSelect` (line 6, column 16) and 60 to `greet` (line 7, column 9), of
    /// `webpack://my-app/./src/greet.ts`, whose eight lines it carries.
    fn fixture_map() -> Value {
        let source = [
            "export function greet(user) {",
            "  const name = user.name;",
            "  return `Hello, ${name}!`;",
            "}",
            "",
            "export function onSelect(item) {",
            "  return greet(item.owner);",
            "}",
        ]
        .join("\n");
        json!({
            "version": 3,
            "file": "main.abc123.js",
            "names": ["greet", "name", "onSelect"],
            "sources": ["webpack://my-app/./src/greet.ts"],
            "sourcesContent": [source],
            "mappings": "AAAgBA,oBACRC,yBAIQC,eACPF",
        })
    }

    fn parsed(bundle_path: &str, map: &Value) -> Result<ParsedSourceMap, String> {
        parse_source_map(bundle_path, &map.to_string()).ok_or_else(|| "the map parses".into())
    }

    fn frame(file_name: &str, line_number: u32, column_number: Option<u32>) -> MinifiedStackFrame {
        MinifiedStackFrame {
            function_name: "e.minified".to_string(),
            file_name: file_name.to_string(),
            line_number,
            column_number,
            in_app: true,
        }
    }

    fn resolve_one(
        frame: MinifiedStackFrame,
        maps: &[ParsedSourceMap],
    ) -> Result<ResolvedStackFrame, String> {
        resolve_frames_with_maps(&[frame], maps)
            .into_iter()
            .next()
            .ok_or_else(|| "one frame in, one out".into())
    }

    #[test]
    fn an_original_source_path_loses_its_bundler_scheme_and_relative_start() {
        assert_eq!(
            clean_source_path("webpack://my-app/src/greet.ts"),
            "src/greet.ts"
        );
        assert_eq!(
            clean_source_path("webpack://my-app/./src/greet.ts"),
            "src/greet.ts"
        );
        assert_eq!(clean_source_path("../../src/greet.ts"), "src/greet.ts");
        assert_eq!(clean_source_path("src/greet.ts"), "src/greet.ts");
        // Nothing left of it: kept as it was.
        assert_eq!(clean_source_path("webpack://my-app"), "webpack://my-app");
        // Not a scheme: kept.
        assert_eq!(clean_source_path("1http://x/a.ts"), "1http://x/a.ts");
    }

    #[test]
    fn source_paths_are_normalized_and_cleaned_as_node_does() {
        // (path, SourceMapResolver.normalizePath, SourceMapResolver.cleanSourcePath),
        // as Node's own functions answer them.
        let cases: [(&str, &str, &str); 25] = [
            (
                "  https://cdn.example.com/assets/app.js?v=1#x ",
                "assets/app.js",
                "  https://cdn.example.com/assets/app.js?v=1#x ",
            ),
            ("C:\\build\\app.js", "C:/build/app.js", "C:\\build\\app.js"),
            ("1http://x/a.js", "1http://x/a.js", "1http://x/a.js"),
            ("/path://x/a.js", "path://x/a.js", "/path://x/a.js"),
            ("a b://x/y.js", "a b://x/y.js", "a b://x/y.js"),
            ("webpack://app/./src/a.ts", "./src/a.ts", "src/a.ts"),
            ("webpack://", "", "webpack://"),
            ("webpack://noslash", "", "webpack://noslash"),
            ("rollup://x/../../lib/b.js", "../../lib/b.js", "lib/b.js"),
            ("./../c.js", "./../c.js", "c.js"),
            ("../", "../", "../"),
            ("./", "./", "./"),
            ("", "", ""),
            ("file:///home/u/a.js", "home/u/a.js", "home/u/a.js"),
            ("///a.js", "a.js", "///a.js"),
            ("http://host", "", "http://host"),
            ("app:///main.js", "main.js", "main.js"),
            ("-x://h/a.js", "-x://h/a.js", "-x://h/a.js"),
            ("a+b.c-d://h/p/q.js", "p/q.js", "p/q.js"),
            ("x:/y", "x:/y", "x:/y"),
            ("./a/./b.js", "./a/./b.js", "a/./b.js"),
            ("webpack:///src/x.js", "src/x.js", "src/x.js"),
            ("?q", "", "?q"),
            ("#h", "", "#h"),
            ("/a/b?x#y", "a/b", "/a/b?x#y"),
        ];
        for (path, normalized, cleaned) in cases {
            assert_eq!(normalize_path(path), normalized, "{path}");
            assert_eq!(clean_source_path(path), cleaned, "{path}");
        }
    }

    #[test]
    fn one_resolve_reads_as_many_bytes_of_maps_as_the_server_is_set_to() {
        assert_eq!(max_bytes_per_resolve_of(Some("1048576")), 1_048_576);
        assert_eq!(max_bytes_per_resolve_of(Some(" 2048 ")), 2048);
        // Unset, empty, none or not a number: Node's 512 MiB.
        for value in [None, Some(""), Some("0"), Some("-5"), Some("lots")] {
            assert_eq!(
                max_bytes_per_resolve_of(value),
                512 * 1024 * 1024,
                "{value:?}"
            );
        }
    }

    #[test]
    fn a_frame_resolves_only_when_it_names_its_file_and_a_line() {
        assert!(can_resolve(&frame("main.abc123.js", 1, None)));
        assert!(!can_resolve(&frame("", 1, None)));
        assert!(!can_resolve(&frame("main.abc123.js", 0, None)));
    }

    #[test]
    fn a_minified_frame_resolves_to_its_original_file_line_column_and_name() -> Result<(), String> {
        let map = parsed("main.abc123.js", &fixture_map())?;
        // 1-based column 46 is 0-based 45: onSelect, at greet.ts line 6.
        let resolved = resolve_one(
            frame("https://app.example.com/assets/main.abc123.js", 1, Some(46)),
            &[map],
        )?;
        assert!(resolved.resolved);
        assert_eq!(resolved.original_file_name.as_deref(), Some("src/greet.ts"));
        assert_eq!(resolved.original_line_number, Some(6));
        // 0-based 16, counted from 1 as the frame's column is.
        assert_eq!(resolved.original_column_number, Some(17));
        assert_eq!(resolved.original_function_name.as_deref(), Some("onSelect"));
        assert!(resolved.in_app);
        // What the frame said is kept beside it.
        assert_eq!(
            resolved.file_name,
            "https://app.example.com/assets/main.abc123.js"
        );
        assert_eq!(resolved.line_number, 1);
        assert_eq!(resolved.column_number, Some(46));
        Ok(())
    }

    #[test]
    fn a_resolved_frame_shows_three_lines_each_side_of_its_original_line() -> Result<(), String> {
        let map = parsed("main.abc123.js", &fixture_map())?;
        let resolved = resolve_one(frame("main.abc123.js", 1, Some(46)), &[map])?;
        let snippet = resolved
            .source_code_snippet
            .ok_or("the map carries its sources")?;
        assert_eq!(snippet.highlight_line, 6);
        assert_eq!(snippet.start_line, 3);
        // Lines 3 to 8 of an eight-line file.
        assert_eq!(snippet.lines.len(), 6);
        assert_eq!(
            snippet.lines.get(3).map(String::as_str),
            Some("export function onSelect(item) {")
        );
        Ok(())
    }

    #[test]
    fn a_column_resolves_through_the_mapping_at_or_before_it() -> Result<(), String> {
        let map = parsed("main.abc123.js", &fixture_map())?;
        let maps = [map];
        // 1-based 21 is 0-based 20: exactly the `name` mapping.
        let exact = resolve_one(frame("main.abc123.js", 1, Some(21)), &maps)?;
        assert_eq!(exact.original_line_number, Some(2));
        assert_eq!(exact.original_function_name.as_deref(), Some("name"));
        // 1-based 31 is 0-based 30, between 20 (`name`) and 45 (`onSelect`): the one before.
        let between = resolve_one(frame("main.abc123.js", 1, Some(31)), &maps)?;
        assert_eq!(between.original_line_number, Some(2));
        assert_eq!(between.original_function_name.as_deref(), Some("name"));
        // 1-based 45 is 0-based 44, the column before `onSelect`'s: still `name`.
        let before = resolve_one(frame("main.abc123.js", 1, Some(45)), &maps)?;
        assert_eq!(before.original_function_name.as_deref(), Some("name"));
        // No column: the line's start.
        let start = resolve_one(frame("main.abc123.js", 1, None), &maps)?;
        assert!(start.resolved);
        assert_eq!(start.original_line_number, Some(1));
        assert_eq!(start.original_function_name.as_deref(), Some("greet"));
        Ok(())
    }

    #[test]
    fn a_column_before_the_lines_first_mapping_is_not_resolved() -> Result<(), String> {
        // One mapping, at 0-based column 10.
        let map = parsed(
            "app.min.js",
            &json!({
                "version": 3,
                "sources": ["src/checkout.ts"],
                "names": ["submitOrder"],
                "mappings": "UAEIA",
            }),
        )?;
        let maps = [map];
        // 1-based 10 is 0-based 9: before it.
        let before = resolve_one(frame("app.min.js", 1, Some(10)), &maps)?;
        assert!(!before.resolved);
        assert_eq!(before.original_file_name, None);
        let at = resolve_one(frame("app.min.js", 1, Some(11)), &maps)?;
        assert!(at.resolved);
        assert_eq!(at.original_line_number, Some(3));
        assert_eq!(at.original_column_number, Some(5));
        Ok(())
    }

    #[test]
    fn a_frame_no_map_or_mapping_holds_is_handed_back_as_it_came() -> Result<(), String> {
        let map = parsed("main.abc123.js", &fixture_map())?;
        let maps = [map];
        let other_bundle = resolve_one(
            frame("https://app.example.com/assets/vendor.js", 1, Some(46)),
            &maps,
        )?;
        assert!(!other_bundle.resolved);
        assert_eq!(other_bundle.original_file_name, None);
        assert_eq!(
            other_bundle.file_name,
            "https://app.example.com/assets/vendor.js"
        );
        // Only generated line 1 is mapped.
        assert!(!resolve_one(frame("main.abc123.js", 99, Some(5)), &maps)?.resolved);
        // A malformed map is none.
        assert!(parse_source_map("main.abc123.js", "{not json").is_none());
        let mut beside_it = fixture_map();
        beside_it["x"] = vec![0; 1_000_000].into();
        assert!(parsed("main.abc123.js", &beside_it).is_err());
        assert!(!resolve_one(frame("main.abc123.js", 1, Some(46)), &[])?.resolved);
        assert!(resolve_frames_with_maps(&[], &maps).is_empty());
        Ok(())
    }

    #[test]
    fn a_mapping_without_a_name_resolves_without_one() -> Result<(), String> {
        // Four fields: no name.
        let map = parsed(
            "app.min.js",
            &json!({ "version": 3, "sources": ["src/a.ts"], "names": [], "mappings": "AACA" }),
        )?;
        let resolved = resolve_one(frame("app.min.js", 1, Some(1)), &[map])?;
        assert!(resolved.resolved);
        assert_eq!(resolved.original_function_name, None);
        assert_eq!(resolved.function_name, "e.minified");
        Ok(())
    }

    #[test]
    fn a_map_without_its_sources_resolves_with_no_snippet() -> Result<(), String> {
        let mut map = fixture_map();
        if let Some(object) = map.as_object_mut() {
            object.remove("sourcesContent");
        }
        let resolved = resolve_one(
            frame("main.abc123.js", 1, Some(46)),
            &[parsed("main.abc123.js", &map)?],
        )?;
        assert!(resolved.resolved);
        assert_eq!(resolved.source_code_snippet, None);
        Ok(())
    }

    #[test]
    fn a_long_line_of_a_snippet_is_cut() -> Result<(), String> {
        let long = "x".repeat(600);
        let map = parsed(
            "app.min.js",
            &json!({
                "version": 3,
                "sources": ["src/a.ts"],
                "sourcesContent": [format!("short\r\n{long}")],
                "names": [],
                "mappings": "AAAA",
            }),
        )?;
        let resolved = resolve_one(frame("app.min.js", 1, Some(1)), &[map])?;
        let snippet = resolved.source_code_snippet.ok_or("a snippet")?;
        assert_eq!(snippet.lines.first().map(String::as_str), Some("short"));
        assert_eq!(
            snippet.lines.get(1).cloned(),
            Some(format!("{}…", "x".repeat(512)))
        );
        Ok(())
    }

    #[test]
    fn a_frame_from_node_modules_is_a_librarys() -> Result<(), String> {
        let mut map = fixture_map();
        map["sources"] = json!(["webpack://my-app/./node_modules/lodash/index.js"]);
        let resolved = resolve_one(
            frame("main.abc123.js", 1, Some(46)),
            &[parsed("main.abc123.js", &map)?],
        )?;
        assert!(resolved.resolved);
        assert_eq!(
            resolved.original_file_name.as_deref(),
            Some("node_modules/lodash/index.js")
        );
        assert!(!resolved.in_app);
        Ok(())
    }

    #[test]
    fn a_bundle_matches_a_file_by_the_segments_that_both_end_in() {
        for (bundle, file, score) in [
            ("static/js/main.js", "static/js/main.js", 10_003),
            ("static/js/main.js.map", "static/js/main.js", 10_003),
            ("js/main.js", "static/js/main.js", 2),
            ("static/js//main.js", "static/js/main.js", 3),
            ("other/main.js", "static/main.js", 1),
            ("shop/checkout", "shop/checkout/", 2),
            ("in.js", "static/main.js", 0),
            ("", "static/main.js", 0),
            ("main.js", "", 0),
        ] {
            assert_eq!(score_bundle_match(bundle, file), score, "{bundle} {file}");
        }
    }

    #[test]
    fn a_frame_resolves_through_the_map_sharing_most_of_its_path_the_first_of_equals(
    ) -> Result<(), String> {
        let mut other = fixture_map();
        other["names"] = json!(["wrongFunction", "wrongFunction", "wrongFunction"]);
        let mut elsewhere = fixture_map();
        elsewhere["names"] = json!(["elsewhere", "elsewhere", "elsewhere"]);
        let frame_file = "https://cdn.example.com/v2/assets/main.abc123.js";
        let best = resolve_one(
            frame(frame_file, 1, Some(46)),
            &[
                parsed("other/main.abc123.js", &other)?,
                parsed("assets/main.abc123.js", &fixture_map())?,
                parsed("elsewhere/main.abc123.js", &elsewhere)?,
            ],
        )?;
        assert_eq!(best.original_function_name.as_deref(), Some("onSelect"));
        let first = resolve_one(
            frame(frame_file, 1, Some(46)),
            &[
                parsed("other/main.abc123.js", &other)?,
                parsed("elsewhere/main.abc123.js", &elsewhere)?,
            ],
        )?;
        assert_eq!(
            first.original_function_name.as_deref(),
            Some("wrongFunction")
        );
        let second_first = resolve_one(
            frame(frame_file, 1, Some(46)),
            &[
                parsed("elsewhere/main.abc123.js", &elsewhere)?,
                parsed("other/main.abc123.js", &other)?,
            ],
        )?;
        assert_eq!(
            second_first.original_function_name.as_deref(),
            Some("elsewhere")
        );
        Ok(())
    }

    #[test]
    fn an_indexed_map_resolves_as_its_section_does() -> Result<(), String> {
        let sectioned = json!({
            "version": 3,
            "sections": [{ "offset": { "line": 0, "column": 0 }, "map": fixture_map() }],
        });
        let resolved = resolve_one(
            frame("main.abc123.js", 1, Some(46)),
            &[parsed("main.abc123.js", &sectioned)?],
        )?;
        assert!(resolved.resolved);
        assert_eq!(resolved.original_file_name.as_deref(), Some("src/greet.ts"));
        assert_eq!(resolved.original_line_number, Some(6));
        assert_eq!(resolved.original_function_name.as_deref(), Some("onSelect"));
        assert_eq!(
            resolved
                .source_code_snippet
                .map(|snippet| snippet.highlight_line),
            Some(6)
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_section_is_read_wherever_it_starts() -> Result<(), Box<dyn std::error::Error>> {
        let map_until = |line: u32| {
            let sections = [0, line].map(
                |line| json!({ "offset": { "line": line, "column": 0 }, "map": fixture_map() }),
            );
            json!({ "version": 3, "sections": sections })
        };
        // The code that reads a map is loaded by the first one, and is no memory that the map takes.
        parsed("main.abc123.js", &map_until(1))?;
        let map = map_until(4_000_000);
        let before = ou_testkit::most_memory_kb()?;
        let maps = [parsed("main.abc123.js", &map)?];
        let took = ou_testkit::most_memory_kb()? - before;
        assert!(took < 8_000, "{took} kB");

        for line in [1, 4_000_001] {
            let resolved = resolve_one(frame("main.abc123.js", line, Some(46)), &maps)?;
            assert_eq!(resolved.original_line_number, Some(6), "{line}");
        }
        // The lines between the sections, and those after the last, have no mapping.
        for line in [2, 4_000_000, 4_000_002, u32::MAX] {
            let resolved = resolve_one(frame("main.abc123.js", line, Some(46)), &maps)?;
            assert!(!resolved.resolved, "{line}");
        }
        Ok(())
    }

    #[test]
    fn a_snippet_ends_where_its_source_does() -> Result<(), String> {
        // Line 7 of `src/a.ts`.
        let snippet_of = |source: &str| {
            let map = parsed(
                "app.min.js",
                &json!({
                    "version": 3,
                    "sources": ["src/a.ts"],
                    "sourcesContent": [source],
                    "names": [],
                    "mappings": "AAMA",
                }),
            )?;
            Ok::<_, String>(resolve_one(frame("app.min.js", 1, None), &[map])?.source_code_snippet)
        };
        let snippet = snippet_of("1\n2\n3\n4\n5\n6\n7\n8")?.ok_or("a snippet")?;
        assert_eq!((snippet.start_line, snippet.highlight_line), (4, 7));
        assert_eq!(snippet.lines, ["4", "5", "6", "7", "8"]);
        let last = snippet_of("1\n2\n3\n4\n5\n6\n")?.ok_or("a snippet")?;
        assert_eq!(last.lines, ["4", "5", "6", ""]);
        // Its source has no such line.
        assert_eq!(snippet_of("1\n2\n3\n4\n5\n6")?, None);
        Ok(())
    }

    #[test]
    fn every_frame_comes_back_even_past_the_frames_one_resolve_resolves() -> Result<(), String> {
        let map = parsed("main.abc123.js", &fixture_map())?;
        let frames: Vec<MinifiedStackFrame> = (0..MAX_FRAMES_TO_RESOLVE + 2)
            .map(|_| frame("main.abc123.js", 1, Some(46)))
            .collect();
        let resolved = resolve_frames_with_maps(&frames, &[map]);
        assert_eq!(resolved.len(), MAX_FRAMES_TO_RESOLVE + 2);
        assert!(resolved
            .iter()
            .take(MAX_FRAMES_TO_RESOLVE)
            .all(|frame| frame.resolved));
        assert!(resolved
            .iter()
            .skip(MAX_FRAMES_TO_RESOLVE)
            .all(|frame| !frame.resolved));
        assert_eq!(
            resolved.last().map(|frame| frame.file_name.as_str()),
            Some("main.abc123.js")
        );
        Ok(())
    }

    #[test]
    fn sanitize_normalize_clean_and_budget_env_cover_edge_cases() {
        assert_eq!(
            max_bytes_per_resolve_of(None),
            DEFAULT_MAX_BYTES_PER_RESOLVE
        );
        assert_eq!(
            max_bytes_per_resolve_of(Some("0")),
            DEFAULT_MAX_BYTES_PER_RESOLVE
        );
        assert_eq!(
            max_bytes_per_resolve_of(Some("bad")),
            DEFAULT_MAX_BYTES_PER_RESOLVE
        );
        assert_eq!(max_bytes_per_resolve_of(Some(" 4096 ")), 4096);
        assert_eq!(
            max_bytes_per_resolve_from_env(&EnvSource::new()),
            DEFAULT_MAX_BYTES_PER_RESOLVE
        );
        assert_eq!(
            max_bytes_per_resolve_from_env(&EnvSource::from_pairs([(
                "SOURCE_MAP_MAX_BYTES_PER_RESOLVE",
                "1048576"
            )])),
            1_048_576
        );
        assert_eq!(
            max_bytes_per_resolve_from_env(&EnvSource::from_pairs([(
                "SOURCE_MAP_MAX_BYTES_PER_RESOLVE",
                "0"
            )])),
            DEFAULT_MAX_BYTES_PER_RESOLVE
        );
        assert!(max_bytes_per_resolve() > 0);

        let sanitized = sanitize_minified_stack_frames(&[
            json!("not-an-object"),
            json!({
                "functionName": "fnA",
                "fileName": "https://cdn.example.com/assets/main.abc123.js?v=1#hash",
                "lineNumber": 1.0,
                "columnNumber": 46.0,
                "inApp": true
            }),
            json!({
                "fileName": "https://only-host",
                "lineNumber": -5.0,
                "columnNumber": -1.0
            }),
        ]);
        assert_eq!(sanitized.len(), 2);
        assert_eq!(sanitized[0].line_number, 1);
        assert_eq!(sanitized[0].column_number, Some(46));
        assert!(sanitized[0].in_app);
        assert_eq!(sanitized[1].line_number, 0);
        assert_eq!(sanitized[1].column_number, None);

        assert_eq!(
            normalize_path("https://cdn.example.com/assets/main.js?v=2#frag"),
            "assets/main.js"
        );
        assert_eq!(normalize_path("https://only-host"), "");
        assert_eq!(clean_source_path("webpack://app/./../src/a.ts"), "src/a.ts");
        assert_eq!(
            clean_source_path("webpack://only-host"),
            "webpack://only-host"
        );
    }

    #[tokio::test]
    async fn resolve_frames_for_service_loads_what_node_stored_and_enforces_budget(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let frames = vec![
            frame("https://app.example/assets/main.abc123.js", 1, Some(46)),
            frame("https://app.example/assets/extra.js", 1, Some(20)),
        ];

        // Short-circuit guards: empty version, None pool, bad UUIDs.
        assert_eq!(
            resolve_frames_for_service(None, "p", "s", "", &frames, 1024)
                .await
                .resolved_count,
            0
        );
        assert_eq!(
            resolve_frames_for_service(None, "p", "s", "1.0.0", &frames, 1024)
                .await
                .resolved_count,
            0
        );

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        assert_eq!(
            resolve_frames_for_service(Some(&pool), "bad-uuid", "bad-uuid", "1.0.0", &frames, 1024)
                .await
                .resolved_count,
            0
        );

        let project_id = Uuid::new_v4();
        let service_id = Uuid::new_v4();
        // No rows -> 0 source maps.
        let none_found = resolve_frames_for_service(
            Some(&pool),
            &project_id.to_string(),
            &service_id.to_string(),
            "1.0.0",
            &frames,
            1024 * 1024,
        )
        .await;
        assert_eq!(none_found.source_map_count, 0);

        let map_json = serde_json::to_string(&fixture_map())?;

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        // Content-addressed map for main.abc123.js
        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMapContent"
               ("_id", "projectId", "serviceId", "contentHash", "compressedContent", "sizeInBytes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'hash-main', $4, $5, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(service_id)
        .bind(STANDARD.decode(STORED_BY_NODE)?)
        .bind(SIZE_STORED_BY_NODE)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMap"
               ("_id", "projectId", "serviceId", "serviceVersion", "bundlePath", "contentHash", "sizeInBytes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, '1.0.0', 'assets/main.abc123.js', 'hash-main', 1000, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(service_id)
        .execute(&mut *tx)
        .await?;

        // Duplicate older row for same bundlePath (should dedup) + inline-content map for extra.js.
        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMap"
               ("_id", "projectId", "serviceId", "serviceVersion", "bundlePath", "contentHash", "sizeInBytes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, '1.0.0', '/assets/main.abc123.js', 'hash-main', 1000, 1, NOW() - INTERVAL '1 hour', NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(service_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMap"
               ("_id", "projectId", "serviceId", "serviceVersion", "bundlePath", "content", "sizeInBytes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, '1.0.0', 'assets/extra.js', $4, 2000, 1, NOW() - INTERVAL '10 minutes', NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(service_id)
        .bind(&map_json)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        // Budget allows both maps -> both frames resolve (kept by hash + inline!).
        let full = resolve_frames_for_service(
            Some(&pool),
            &project_id.to_string(),
            &service_id.to_string(),
            "1.0.0",
            &frames,
            10_000,
        )
        .await;
        assert_eq!(full.source_map_count, 2);
        assert_eq!(full.resolved_count, 2);
        assert_eq!(
            full.frames[0].original_file_name.as_deref(),
            Some("src/greet.ts")
        );
        assert_eq!(full.source_maps_skipped_for_size, 0);

        // Tight budget skips second map after selecting the best match.
        let tight = resolve_frames_for_service(
            Some(&pool),
            &project_id.to_string(),
            &service_id.to_string(),
            "1.0.0",
            &frames,
            1500,
        )
        .await;
        assert_eq!(tight.source_maps_skipped_for_size, 1);
        assert_eq!(tight.resolved_count, 1);
        Ok(())
    }
}
