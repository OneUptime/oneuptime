//! Phase 3.4 (#13718): Source Map Upload (`POST /source-maps/v1/upload`),
//! `ou-blob` Storage with Legacy DB Blob Fallback, and Pure-Rust Zero-Unsafe
//! Source Map v3 VLQ Decoder & Binary-Search JS Stack-Trace Symbolicator
//! matching `@jridgewell/trace-mapping` output byte-for-byte.

use crate::auth::{
    authenticate_telemetry_token, bearer_as_sent, read_token_or, stamp_key_use,
    TelemetryIngestSurface, TelemetryKeyStore,
};
use crate::secondary::LARGE_BODY_LIMIT;
use crate::wire::{
    decode_http_body, header_str, json_refusal, parse_multipart_form, sha256_hex, WireCodecError,
    UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ou_blob::{BlobError, BlobStore};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum length for `serviceName` and `serviceVersion` (`ShortText`).
pub const MAX_SHORT_TEXT_LEN: usize = 100;
/// Maximum length for `bundlePath` (`LongText`).
pub const MAX_BUNDLE_PATH_LEN: usize = 500;
/// Default maximum size of a single source map file (25 MiB).
pub const DEFAULT_MAX_SOURCE_MAP_FILE_BYTES: usize = 25 * 1024 * 1024;
/// Default maximum source map files per upload request.
pub const DEFAULT_MAX_FILES_PER_REQUEST: usize = 50;
/// Default maximum source maps stored per `(projectId, serviceId, serviceVersion)` release.
pub const DEFAULT_MAX_MAPS_PER_RELEASE: usize = 200;
/// Context lines included before and after the resolved line.
pub const SNIPPET_CONTEXT_LINES: usize = 3;
/// Maximum line length included in a snippet before appending `…`.
pub const MAX_SNIPPET_LINE_LENGTH: usize = 512;
/// Maximum stack frames resolved in one call.
pub const MAX_FRAMES_TO_RESOLVE: usize = 500;

// ============================================================================
// 1. Pure-Rust Source Map v3 VLQ Decoder & Binary-Search Symbolicator
// ============================================================================

/// A source code snippet centered on a resolved original line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCodeSnippet {
    /// 1-based line number of `lines[0]`.
    pub start_line: u32,
    /// Lines of source code around `highlight_line`.
    pub lines: Vec<String>,
    /// 1-based line number of the resolved frame.
    pub highlight_line: u32,
}

/// Result of resolving a generated `(line, column)` position in a Source Map v3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginalPosition {
    /// Original source path (after `sourceRoot` resolution).
    pub source: String,
    /// 1-based original line number.
    pub line: u32,
    /// 0-based original column number (matching `@jridgewell/trace-mapping`).
    pub column: u32,
    /// Optional original identifier name.
    pub name: Option<String>,
    /// Optional context snippet from `sourcesContent`.
    pub snippet: Option<SourceCodeSnippet>,
}

/// A parsed minified stack frame (from Chrome/V8, Firefox, or Safari traces).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MinifiedStackFrame {
    /// Function name as reported by the runtime.
    pub function_name: String,
    /// Bundle filename or URL.
    pub file_name: String,
    /// 1-based line number.
    pub line_number: u32,
    /// Optional 1-based column number.
    pub column_number: Option<u32>,
    /// Whether the frame belongs to application code.
    pub in_app: bool,
}

/// A stack frame after symbolication against uploaded source maps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedStackFrame {
    /// Original minified function name.
    pub function_name: String,
    /// Original minified file name or URL.
    pub file_name: String,
    /// Original minified 1-based line number.
    pub line_number: u32,
    /// Original minified 1-based column number.
    pub column_number: Option<u32>,
    /// Whether this frame was resolved via a source map.
    pub resolved: bool,
    /// Cleaned original source path (without bundler scheme or leading `./`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_file_name: Option<String>,
    /// 1-based original line number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_line_number: Option<u32>,
    /// 1-based original column number (`position.column + 1`, matching `SourceMapResolver.ts`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_column_number: Option<u32>,
    /// Original symbol name from `names[]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_function_name: Option<String>,
    /// Optional source context snippet from `sourcesContent[]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_code_snippet: Option<SourceCodeSnippet>,
    /// Whether this frame is application code (false for `node_modules/`).
    pub in_app: bool,
}

/// An uploaded source map bundle ready for resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMapBundle {
    /// Bundle path (e.g. `"main.abc123.js"` or `"assets/app.js"`).
    pub bundle_path: String,
    /// Raw Source Map v3 JSON text.
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MappingSegment {
    generated_col: u32,
    source_idx: Option<u32>,
    original_line: u32, // 0-based
    original_col: u32,  // 0-based
    name_idx: Option<u32>,
}

/// Decoded, binary-searchable Source Map v3 index (supporting plain and indexed `sections` maps).
#[derive(Debug, Clone)]
pub struct SourceMapIndex {
    sources: Vec<Option<String>>,
    resolved_sources: Vec<String>,
    sources_content: Vec<Option<String>>,
    names: Vec<String>,
    /// Zero-based generated line -> sorted segments by `generated_col`.
    lines: Vec<Vec<MappingSegment>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSourceMapV3 {
    version: Value,
    #[serde(default)]
    source_root: Option<String>,
    #[serde(default)]
    sources: Vec<Option<String>>,
    #[serde(default)]
    sources_content: Vec<Option<String>>,
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    mappings: Option<String>,
    #[serde(default)]
    sections: Option<Vec<RawSourceMapSection>>,
}

#[derive(Debug, Deserialize)]
struct RawSourceMapSection {
    offset: RawSectionOffset,
    map: RawSourceMapV3,
}

#[derive(Debug, Deserialize)]
struct RawSectionOffset {
    line: u32,
    column: u32,
}

/// Validates that `content` is a conformant Source Map v3 JSON document.
pub fn validate_source_map_content(content: &str) -> Result<(), String> {
    let val: Value =
        serde_json::from_str(content).map_err(|_| "Source map is not valid JSON.".to_string())?;
    let Some(obj) = val.as_object() else {
        return Err("Source map must be a JSON object.".to_string());
    };
    // Node compares with `!== 3`, so 3.0 is version 3 too.
    if obj.get("version").and_then(Value::as_f64) != Some(3.0) {
        return Err(
            "Source map must be version 3 (the version field must be the number 3).".to_string(),
        );
    }
    let has_mappings = obj.get("mappings").is_some_and(Value::is_string);
    let has_sections = obj.get("sections").is_some_and(Value::is_array);
    if !has_mappings && !has_sections {
        return Err("Source map must have a mappings string or a sections array.".to_string());
    }
    Ok(())
}

impl SourceMapIndex {
    /// Parses a plain or indexed (`sections`) Source Map v3 JSON string into a
    /// binary-searchable `SourceMapIndex`.
    ///
    /// Stricter than trace-mapping, which Node uses: a map whose `sources`
    /// or `names` hold something other than strings (or null sources), or
    /// whose mappings hold a character that is not Base64, is refused
    /// whole, where trace-mapping reads on and resolves what it can.
    pub fn parse(content: &str) -> Result<Self, String> {
        validate_source_map_content(content)?;
        let raw: RawSourceMapV3 = serde_json::from_str(content)
            .map_err(|e| format!("failed to deserialize source map v3: {e}"))?;
        let mut index = Self {
            sources: Vec::new(),
            resolved_sources: Vec::new(),
            sources_content: Vec::new(),
            names: Vec::new(),
            lines: Vec::new(),
        };
        index.append_map(&raw, 0, 0)?;
        for line in &mut index.lines {
            line.sort_by_key(|seg| seg.generated_col);
        }
        Ok(index)
    }

    fn append_map(
        &mut self,
        raw: &RawSourceMapV3,
        line_offset: u32,
        col_offset: u32,
    ) -> Result<(), String> {
        if raw.version.as_f64() != Some(3.0) {
            return Err("source map version must be 3".to_string());
        }

        if let Some(ref sections) = raw.sections {
            for sec in sections {
                self.append_map(
                    &sec.map,
                    line_offset.saturating_add(sec.offset.line),
                    if sec.offset.line == 0 {
                        col_offset.saturating_add(sec.offset.column)
                    } else {
                        sec.offset.column
                    },
                )?;
            }
            return Ok(());
        }

        let source_base = self.sources.len() as u32;
        let name_base = self.names.len() as u32;
        let source_root = raw.source_root.as_deref().unwrap_or("");

        for (i, src) in raw.sources.iter().enumerate() {
            self.sources.push(src.clone());
            // trace-mapping resolves a null source as an empty one, against
            // the source root; with no root it stays empty, and a frame that
            // maps to it is not resolved.
            let resolved = join_source_root(source_root, src.as_deref().unwrap_or(""));
            self.resolved_sources.push(resolved);
            let sc = raw.sources_content.get(i).cloned().unwrap_or(None);
            self.sources_content.push(sc);
        }
        for name in &raw.names {
            self.names.push(name.clone());
        }

        let Some(ref mappings) = raw.mappings else {
            return Ok(());
        };
        if mappings.is_empty() {
            return Ok(());
        }

        let mut prev_src: i64 = 0;
        let mut prev_orig_line: i64 = 0;
        let mut prev_orig_col: i64 = 0;
        let mut prev_name: i64 = 0;

        for (rel_line_idx, line_str) in mappings.split(';').enumerate() {
            let gen_line = line_offset as usize + rel_line_idx;
            if gen_line >= self.lines.len() {
                self.lines.resize_with(gen_line + 1, Vec::new);
            }
            if line_str.is_empty() {
                continue;
            }
            let mut prev_gen_col: i64 = if rel_line_idx == 0 {
                i64::from(col_offset)
            } else {
                0
            };

            for seg_str in line_str.split(',') {
                // An empty segment decodes to no fields and is skipped; any
                // other decodes to at least one.
                let fields = decode_vlq_segment(seg_str)?;
                let Some(&generated_delta) = fields.first() else {
                    continue;
                };
                prev_gen_col = prev_gen_col.saturating_add(generated_delta);
                let generated_col = u32::try_from(prev_gen_col).unwrap_or(0);

                if fields.len() >= 4 {
                    prev_src = prev_src.saturating_add(fields[1]);
                    prev_orig_line = prev_orig_line.saturating_add(fields[2]);
                    prev_orig_col = prev_orig_col.saturating_add(fields[3]);

                    let source_idx = u32::try_from(prev_src)
                        .ok()
                        .map(|i| source_base.saturating_add(i));
                    let original_line = u32::try_from(prev_orig_line).unwrap_or(0);
                    let original_col = u32::try_from(prev_orig_col).unwrap_or(0);
                    let name_idx = if fields.len() >= 5 {
                        prev_name = prev_name.saturating_add(fields[4]);
                        u32::try_from(prev_name)
                            .ok()
                            .map(|i| name_base.saturating_add(i))
                    } else {
                        None
                    };

                    self.lines[gen_line].push(MappingSegment {
                        generated_col,
                        source_idx,
                        original_line,
                        original_col,
                        name_idx,
                    });
                } else {
                    // 1-field unmapped segment
                    self.lines[gen_line].push(MappingSegment {
                        generated_col,
                        source_idx: None,
                        original_line: 0,
                        original_col: 0,
                        name_idx: None,
                    });
                }
            }
        }

        Ok(())
    }

    /// Resolves a generated `(line, column)` where `line` is 1-based and `column` is
    /// 0-based (matching `@jridgewell/trace-mapping::originalPositionFor` with
    /// Greatest-Lower-Bound bias).
    pub fn resolve_position(&self, line: u32, column: u32) -> Option<OriginalPosition> {
        if line == 0 {
            return None;
        }
        let line_idx = (line - 1) as usize;
        let segments = self.lines.get(line_idx)?;
        if segments.is_empty() {
            return None;
        }

        // Binary search Greatest Lower Bound: rightmost segment with generated_col <= column.
        let upper = segments.partition_point(|seg| seg.generated_col <= column);
        if upper == 0 {
            return None;
        }
        let seg = segments[upper - 1];
        let src_idx = usize::try_from(seg.source_idx?).ok()?;
        let source = self
            .resolved_sources
            .get(src_idx)
            .filter(|s| !s.is_empty())
            .cloned()?;
        let orig_line = seg.original_line.saturating_add(1);
        let name = seg
            .name_idx
            .and_then(|idx| self.names.get(idx as usize))
            .cloned();
        let snippet = self.extract_snippet(src_idx, orig_line);

        Some(OriginalPosition {
            source,
            line: orig_line,
            column: seg.original_col,
            name,
            snippet,
        })
    }

    fn extract_snippet(&self, source_idx: usize, line_1based: u32) -> Option<SourceCodeSnippet> {
        let content = self.sources_content.get(source_idx)?.as_deref()?;
        if content.is_empty() {
            return None;
        }
        let all_lines: Vec<&str> = content.split('\n').collect();
        let line_idx = usize::try_from(line_1based).ok()?;
        if line_idx < 1 || line_idx > all_lines.len() {
            return None;
        }
        let start_line = line_idx.saturating_sub(SNIPPET_CONTEXT_LINES).max(1);
        let end_line = (line_idx + SNIPPET_CONTEXT_LINES).min(all_lines.len());
        let mut lines = Vec::with_capacity(end_line - start_line + 1);
        for i in start_line..=end_line {
            let text = all_lines[i - 1];
            if text.chars().count() > MAX_SNIPPET_LINE_LENGTH {
                let mut truncated: String = text.chars().take(MAX_SNIPPET_LINE_LENGTH).collect();
                truncated.push('…');
                lines.push(truncated);
            } else {
                lines.push(text.to_string());
            }
        }
        Some(SourceCodeSnippet {
            start_line: start_line as u32,
            lines,
            highlight_line: line_1based,
        })
    }
}

fn join_source_root(source_root: &str, source: &str) -> String {
    if source_root.is_empty()
        || source.starts_with('/')
        || source.contains("://")
        || source.starts_with("data:")
    {
        return source.to_string();
    }
    let root = source_root.trim_end_matches('/');
    format!("{root}/{source}")
}

/// Decodes a single Base64-VLQ segment string (1, 4, or 5 signed integers).
pub fn decode_vlq_segment(segment: &str) -> Result<Vec<i64>, String> {
    let mut values = Vec::with_capacity(5);
    let mut result: i64 = 0;
    let mut shift: u32 = 0;

    for byte in segment.bytes() {
        let digit = base64_vlq_digit(byte)
            .ok_or_else(|| format!("invalid VLQ base64 character: 0x{byte:02x}"))?;
        let continuation = (digit & 32) != 0;
        let payload = i64::from(digit & 31);
        if shift >= 60 {
            return Err("VLQ integer overflow".to_string());
        }
        result |= payload << shift;
        shift += 5;

        if !continuation {
            let negative = (result & 1) == 1;
            let magnitude = result >> 1;
            let signed = if negative { -magnitude } else { magnitude };
            values.push(signed);
            result = 0;
            shift = 0;
        }
    }

    if shift != 0 {
        return Err("truncated VLQ sequence".to_string());
    }

    Ok(values)
}

fn base64_vlq_digit(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// The length of a leading `scheme://`, as Node's
/// `/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//` matches it.
fn scheme_prefix_len(path: &str) -> Option<usize> {
    let scheme_end = path.find("://")?;
    let scheme = &path.as_bytes()[..scheme_end];
    let valid = scheme.first().is_some_and(u8::is_ascii_alphabetic)
        && scheme
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(b));
    valid.then_some(scheme_end + 3)
}

/// Normalizes a bundle path or frame URL for matching (matches `SourceMapResolver.normalizePath`).
pub fn normalize_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    if let Some(start) = scheme_prefix_len(&normalized) {
        let after_scheme = &normalized[start..];
        normalized = after_scheme
            .find('/')
            .map_or_else(String::new, |idx| after_scheme[idx..].to_string());
    }
    if let Some(q) = normalized.find('?') {
        normalized.truncate(q);
    }
    if let Some(h) = normalized.find('#') {
        normalized.truncate(h);
    }
    normalized.trim_start_matches('/').to_string()
}

/// Computes segment-aligned trailing match score between a frame filename and bundle path.
pub fn match_score(frame_file_name: &str, bundle_path: &str) -> usize {
    let frame_norm = normalize_path(frame_file_name);
    let bundle_norm = normalize_path(bundle_path);
    let frame_segs: Vec<&str> = frame_norm.split('/').filter(|s| !s.is_empty()).collect();
    let bundle_segs: Vec<&str> = bundle_norm.split('/').filter(|s| !s.is_empty()).collect();
    if frame_segs.is_empty() || bundle_segs.is_empty() {
        return 0;
    }
    let mut shared = 0;
    while shared < frame_segs.len()
        && shared < bundle_segs.len()
        && frame_segs[frame_segs.len() - 1 - shared] == bundle_segs[bundle_segs.len() - 1 - shared]
    {
        shared += 1;
    }
    shared
}

/// Strips bundler schemes (`webpack://app/`, `rollup://...`) and leading `./` / `../`.
pub fn clean_source_path(source_path: &str) -> String {
    let mut cleaned = source_path.to_string();
    if let Some(start) = scheme_prefix_len(&cleaned) {
        let after_scheme = &cleaned[start..];
        cleaned = after_scheme
            .find('/')
            .map_or_else(String::new, |idx| after_scheme[idx + 1..].to_string());
    }
    loop {
        if let Some(rest) = cleaned.strip_prefix("./") {
            cleaned = rest.to_string();
        } else if let Some(rest) = cleaned.strip_prefix("../") {
            cleaned = rest.to_string();
        } else {
            break;
        }
    }
    if cleaned.is_empty() {
        source_path.to_string()
    } else {
        cleaned
    }
}

/// Parses Chrome/V8, Firefox, and Safari multi-line JS stack traces into frames.
///
/// This is not a port of Node's StackTraceParser, which also reads V8
/// `eval at` frames, names a frame without a function `<anonymous>`,
/// decides `inApp` per file and reads more browser forms. No route uses it:
/// the ingest endpoints take frames the recorder has already parsed.
pub fn parse_stack_trace(stack_trace: &str) -> Vec<MinifiedStackFrame> {
    let mut frames = Vec::new();
    for raw_line in stack_trace.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // Chrome/V8: "at fnName (file:line:col)" or "at file:line:col"
        if let Some(after_at) = line.strip_prefix("at ") {
            let trimmed = after_at.trim();
            if let Some(open_paren) = trimmed.rfind('(') {
                if let Some(loc) = trimmed[open_paren + 1..].strip_suffix(')') {
                    let func = trimmed[..open_paren].trim().to_string();
                    if let Some((file, line_no, col_no)) = split_location(loc) {
                        frames.push(MinifiedStackFrame {
                            function_name: func,
                            file_name: file,
                            line_number: line_no,
                            column_number: col_no,
                            in_app: true,
                        });
                        continue;
                    }
                }
            }
            if let Some((file, line_no, col_no)) = split_location(trimmed) {
                frames.push(MinifiedStackFrame {
                    function_name: String::new(),
                    file_name: file,
                    line_number: line_no,
                    column_number: col_no,
                    in_app: true,
                });
                continue;
            }
        }
        // Firefox / Safari: "fnName@https://.../main.js:1:46" or "@https://.../main.js:1:46"
        if let Some((func, loc)) = line.split_once('@') {
            if let Some((file, line_no, col_no)) = split_location(loc.trim()) {
                frames.push(MinifiedStackFrame {
                    function_name: func.trim().to_string(),
                    file_name: file,
                    line_number: line_no,
                    column_number: col_no,
                    in_app: true,
                });
            }
        }
    }
    frames
}

fn split_location(loc: &str) -> Option<(String, u32, Option<u32>)> {
    let (before_last, last_part) = loc.rsplit_once(':')?;
    let last_num = last_part.parse::<u32>().ok()?;
    if let Some((file_part, line_part)) = before_last.rsplit_once(':') {
        if let Ok(line_num) = line_part.parse::<u32>() {
            if !file_part.is_empty() {
                return Some((file_part.to_string(), line_num, Some(last_num)));
            }
        }
    }
    if before_last.is_empty() {
        return None;
    }
    Some((before_last.to_string(), last_num, None))
}

/// Resolves a list of minified stack frames against uploaded source map bundles.
pub fn resolve_frames(
    frames: &[MinifiedStackFrame],
    bundles: &[SourceMapBundle],
) -> Vec<ResolvedStackFrame> {
    let mut parsed_cache: HashMap<&str, Option<SourceMapIndex>> = HashMap::new();
    let mut out = Vec::with_capacity(frames.len());

    for (idx, frame) in frames.iter().enumerate() {
        let unresolved = ResolvedStackFrame {
            function_name: frame.function_name.clone(),
            file_name: frame.file_name.clone(),
            line_number: frame.line_number,
            column_number: frame.column_number,
            resolved: false,
            original_file_name: None,
            original_line_number: None,
            original_column_number: None,
            original_function_name: None,
            source_code_snippet: None,
            in_app: frame.in_app,
        };

        if idx >= MAX_FRAMES_TO_RESOLVE || frame.file_name.is_empty() || frame.line_number == 0 {
            out.push(unresolved);
            continue;
        }

        let mut best: Option<&SourceMapBundle> = None;
        let mut best_score = 0usize;
        for b in bundles {
            let sc = match_score(&frame.file_name, &b.bundle_path);
            if sc > best_score {
                best_score = sc;
                best = Some(b);
            }
        }
        let Some(chosen) = best else {
            out.push(unresolved);
            continue;
        };

        let parsed = parsed_cache
            .entry(chosen.bundle_path.as_str())
            .or_insert_with(|| SourceMapIndex::parse(&chosen.content).ok());
        let Some(index) = parsed.as_ref() else {
            out.push(unresolved);
            continue;
        };

        let col_0based = frame.column_number.unwrap_or(1).saturating_sub(1);
        let Some(pos) = index.resolve_position(frame.line_number, col_0based) else {
            out.push(unresolved);
            continue;
        };

        let original_file_name = clean_source_path(&pos.source);
        let in_app = !original_file_name.contains("node_modules/");
        out.push(ResolvedStackFrame {
            function_name: frame.function_name.clone(),
            file_name: frame.file_name.clone(),
            line_number: frame.line_number,
            column_number: frame.column_number,
            resolved: true,
            original_file_name: Some(original_file_name),
            original_line_number: Some(pos.line),
            original_column_number: Some(pos.column + 1),
            original_function_name: pos.name,
            source_code_snippet: pos.snippet,
            in_app,
        });
    }

    out
}

/// Parses and symbolicates a raw JS stack trace string (Chrome/V8, Firefox, or Safari).
pub fn symbolicate_stack_trace(
    stack_trace: &str,
    bundles: &[SourceMapBundle],
) -> Vec<ResolvedStackFrame> {
    let frames = parse_stack_trace(stack_trace);
    resolve_frames(&frames, bundles)
}

// ============================================================================
// 2. Source Map `ou-blob` Storage & Upload Route (`POST /source-maps/v1/upload`)
// ============================================================================

/// Stored metadata record for an uploaded source map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSourceMapMeta {
    /// Owning project ID.
    pub project_id: String,
    /// Service ID.
    pub service_id: String,
    /// Service name.
    pub service_name: String,
    /// Release / service version.
    pub service_version: String,
    /// Minified bundle path (e.g. `main.abc123.js`).
    pub bundle_path: String,
    /// `ou-blob` object key where the raw map JSON is stored.
    pub blob_key: String,
    /// Size in bytes.
    pub size_bytes: usize,
    /// Optional legacy DB JSON string fallback (for pre-blob maps).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_db_content: Option<String>,
}

/// Computes canonical `ou-blob` storage key for a source map.
pub fn source_map_blob_key(
    project_id: &str,
    service_id: &str,
    service_version: &str,
    bundle_path: &str,
) -> String {
    let safe_ver = sha256_hex(service_version.as_bytes());
    let safe_bundle = sha256_hex(bundle_path.as_bytes());
    format!("source-maps/{project_id}/{service_id}/{safe_ver}/{safe_bundle}.map")
}

type ReleaseKey = (String, String, String);
type ReleaseMapStore = HashMap<ReleaseKey, Vec<StoredSourceMapMeta>>;

/// State backing `POST /source-maps/v1/upload` and symbolication lookups.
#[derive(Debug, Clone)]
pub struct SourceMapState {
    /// Telemetry key store (Server keys only).
    pub key_store: Arc<dyn TelemetryKeyStore>,
    /// Blob storage backend (`ou-blob`).
    pub blob_store: BlobStore,
    /// Maximum single source map file bytes.
    pub max_file_size_bytes: usize,
    /// Maximum files per single upload request.
    pub max_files_per_request: usize,
    /// Maximum source maps retained per release.
    pub max_maps_per_release: usize,
    /// Service name -> deterministic service ID per project.
    services: Arc<RwLock<HashMap<(String, String), String>>>,
    /// Stored metadata keyed by `(projectId, serviceId, serviceVersion)` -> list of maps.
    releases: Arc<RwLock<ReleaseMapStore>>,
}

impl SourceMapState {
    /// Creates a new `SourceMapState` with default production limits.
    pub fn new(key_store: Arc<dyn TelemetryKeyStore>, blob_store: BlobStore) -> Self {
        Self {
            key_store,
            blob_store,
            max_file_size_bytes: DEFAULT_MAX_SOURCE_MAP_FILE_BYTES,
            max_files_per_request: DEFAULT_MAX_FILES_PER_REQUEST,
            max_maps_per_release: DEFAULT_MAX_MAPS_PER_RELEASE,
            services: Arc::new(RwLock::new(HashMap::new())),
            releases: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Inserts a legacy DB-backed source map entry (without `ou-blob` object) to verify fallback.
    pub fn insert_legacy_map(&self, meta: StoredSourceMapMeta) {
        let key = (
            meta.project_id.clone(),
            meta.service_id.clone(),
            meta.service_version.clone(),
        );
        self.releases.write().entry(key).or_default().push(meta);
    }

    /// Loads all `SourceMapBundle`s for a release from `ou-blob`, transparently falling back
    /// to `legacy_db_content` when a legacy row has no blob object.
    pub async fn load_release_bundles(
        &self,
        project_id: &str,
        service_id: &str,
        service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, BlobError> {
        let metas = self
            .releases
            .read()
            .get(&(
                project_id.to_string(),
                service_id.to_string(),
                service_version.to_string(),
            ))
            .cloned()
            .unwrap_or_default();

        let mut bundles = Vec::with_capacity(metas.len());
        for meta in metas {
            let content = match self.blob_store.get(&meta.blob_key).await {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(BlobError::NotFound(_)) => {
                    if let Some(legacy) = meta.legacy_db_content {
                        legacy
                    } else {
                        continue;
                    }
                }
                Err(err) => return Err(err),
            };
            bundles.push(SourceMapBundle {
                bundle_path: meta.bundle_path,
                content,
            });
        }
        Ok(bundles)
    }

    fn resolve_or_create_service(&self, project_id: &str, service_name: &str) -> String {
        let key = (project_id.to_string(), service_name.to_ascii_lowercase());
        let mut guard = self.services.write();
        guard
            .entry(key)
            .or_insert_with(|| Uuid::new_v4().to_string())
            .clone()
    }
}

/// Builds the Axum router mounting `POST /source-maps/v1/upload` under `["/telemetry", "/"]`.
pub fn router(state: SourceMapState) -> Router {
    let prefixed = Router::new()
        .route("/source-maps/v1/upload", post(upload_source_maps))
        .with_state(state.clone());

    Router::new()
        .nest("/telemetry", prefixed.clone())
        .merge(prefixed)
        .layer(axum::middleware::from_fn_with_state(
            state.key_store,
            stamp_key_use,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

async fn upload_source_maps(
    State(state): State<SourceMapState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let token = read_token_or(&headers, bearer_as_sent(&headers));
    let policy = match authenticate_telemetry_token(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SourceMap,
    )
    .await
    {
        Ok(p) => p,
        Err(refusal) => return refusal.into_response(),
    };

    let decoded = match decode_http_body(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)
    {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { max_bytes }) => {
            return json_refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Upload exceeds {max_bytes} bytes."),
            )
        }
        Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.to_string()),
    };

    let ct = header_str(&headers, "content-type").unwrap_or("");
    let parsed = match parse_multipart_form(ct, &decoded, state.max_files_per_request) {
        Ok(mp) => mp,
        Err(WireCodecError::TooLarge { .. }) => {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "At most {} source maps can be uploaded in one request. Split the upload across requests — up to {} maps are kept per release.",
                    state.max_files_per_request, state.max_maps_per_release
                ),
            )
        }
        Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.to_string()),
    };

    let service_name = parsed.field("serviceName").unwrap_or("").trim().to_string();
    let service_version = parsed
        .field("serviceVersion")
        .unwrap_or("")
        .trim()
        .to_string();
    if service_name.is_empty() {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "serviceName is required. Send the same value as the service.name OpenTelemetry resource attribute.",
        );
    }
    if service_version.is_empty() {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "serviceVersion is required. Send the same value as the service.version OpenTelemetry resource attribute.",
        );
    }
    // Lengths count UTF-16 units, as Node's `.length` does.
    if service_name.encode_utf16().count() > MAX_SHORT_TEXT_LEN {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!("serviceName must be at most {MAX_SHORT_TEXT_LEN} characters."),
        );
    }
    if service_version.encode_utf16().count() > MAX_SHORT_TEXT_LEN {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!("serviceVersion must be at most {MAX_SHORT_TEXT_LEN} characters."),
        );
    }

    if parsed.files.is_empty() {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "No source map files were uploaded. Attach at least one .map file as a multipart file part.",
        );
    }

    let explicit_bundle = parsed.field("bundlePath").unwrap_or("").trim().to_string();
    if !explicit_bundle.is_empty() && parsed.files.len() > 1 {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            "bundlePath can only be used when uploading a single file. For multiple files, name each file after its bundle (for example main.a8f1b2.js.map).",
        );
    }

    // Validate every file before storing any (atomic release guarantee)
    let mut validated: Vec<(String, String)> = Vec::with_capacity(parsed.files.len());
    let max_megabytes = js_megabytes(state.max_file_size_bytes);

    for file in &parsed.files {
        let bundle_path = if !explicit_bundle.is_empty() {
            explicit_bundle.clone()
        } else {
            bundle_path_from_filename(&file.file_name)
        };
        if bundle_path.is_empty() {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                "Could not determine the bundle path for an uploaded file. Name the file after its bundle (for example main.a8f1b2.js.map) or pass a bundlePath field.",
            );
        }
        if bundle_path.encode_utf16().count() > MAX_BUNDLE_PATH_LEN {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!("Bundle path must be at most {MAX_BUNDLE_PATH_LEN} characters."),
            );
        }
        if file.bytes.is_empty() {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!("Uploaded file for bundle {bundle_path} is empty."),
            );
        }
        if file.bytes.len() > state.max_file_size_bytes {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "Source map for bundle {bundle_path} is too large. The maximum size is {max_megabytes} MB."
                ),
            );
        }
        let content = String::from_utf8_lossy(&file.bytes).into_owned();
        if content.len() > state.max_file_size_bytes {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "Source map for bundle {bundle_path} is too large after decoding. The maximum size is {max_megabytes} MB."
                ),
            );
        }
        if let Err(msg) = validate_source_map_content(&content) {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!("File for bundle {bundle_path} is not a valid source map: {msg}"),
            );
        }
        validated.push((bundle_path, content));
    }
    // Node checks for a repeated bundle once every file is valid.
    let mut seen_paths = HashSet::new();
    if let Some((bundle_path, _)) = validated.iter().find(|(p, _)| !seen_paths.insert(p)) {
        return json_refusal(
            StatusCode::BAD_REQUEST,
            format!("Bundle {bundle_path} appears more than once in this request."),
        );
    }

    let service_id = state.resolve_or_create_service(&policy.project_id, &service_name);
    let release_key = (
        policy.project_id.clone(),
        service_id.clone(),
        service_version.clone(),
    );

    // Check per-release ceiling
    {
        let releases = state.releases.read();
        let existing: HashSet<String> = releases
            .get(&release_key)
            .map(|list| list.iter().map(|m| m.bundle_path.clone()).collect())
            .unwrap_or_default();
        let mut combined = existing.clone();
        for (bp, _) in &validated {
            combined.insert(bp.clone());
        }
        if combined.len() > state.max_maps_per_release {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                format!(
                    "This release already has {} source maps and this upload would take it past the limit of {} per release. Delete unused maps, use a new serviceVersion, or raise SOURCE_MAP_MAX_MAPS_PER_RELEASE.",
                    existing.len(),
                    state.max_maps_per_release
                ),
            );
        }
    }

    let mut saved_metas = Vec::with_capacity(validated.len());
    for (bundle_path, content) in validated {
        let blob_key = source_map_blob_key(
            &policy.project_id,
            &service_id,
            &service_version,
            &bundle_path,
        );
        let size_bytes = content.len();
        // Node keeps the map in Postgres, and a failure there reaches its
        // error handler; here it goes to the blob store, and a failure is
        // answered 503 so the uploader sends it again.
        if state
            .blob_store
            .put(&blob_key, Bytes::from(content.into_bytes()))
            .await
            .is_err()
        {
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            );
        }
        saved_metas.push(StoredSourceMapMeta {
            project_id: policy.project_id.clone(),
            service_id: service_id.clone(),
            service_name: service_name.clone(),
            service_version: service_version.clone(),
            bundle_path,
            blob_key,
            size_bytes,
            legacy_db_content: None,
        });
    }

    {
        let mut releases = state.releases.write();
        let list = releases.entry(release_key).or_default();
        for meta in &saved_metas {
            list.retain(|existing| existing.bundle_path != meta.bundle_path);
            list.push(meta.clone());
        }
    }

    // Node's answer names each map's row; no row is kept here, so `_id` is
    // empty, as Node's is for a row without an id.
    let summary: Vec<Value> = saved_metas
        .iter()
        .map(|m| {
            json!({
                "_id": "",
                "bundlePath": m.bundle_path,
                "serviceVersion": m.service_version,
                "sizeInBytes": m.size_bytes,
            })
        })
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "serviceId": service_id,
            "serviceName": service_name,
            "serviceVersion": service_version,
            "sourceMaps": summary,
        })),
    )
        .into_response()
}

/// Node's bundlePathFromFileName: the trimmed name without a `.map` ending
/// in any case.
fn bundle_path_from_filename(filename: &str) -> String {
    let trimmed = filename.trim();
    let stem_len = trimmed.len().saturating_sub(4);
    let has_map_ending = trimmed
        .get(stem_len..)
        .is_some_and(|ending| ending.eq_ignore_ascii_case(".map"));
    let stem = if has_map_ending {
        &trimmed[..stem_len]
    } else {
        trimmed
    };
    stem.to_string()
}

/// Bytes as megabytes, written as JavaScript writes the number (`50`,
/// `0.001953125`).
fn js_megabytes(bytes: usize) -> String {
    (bytes as f64 / 1_048_576.0).to_string()
}
