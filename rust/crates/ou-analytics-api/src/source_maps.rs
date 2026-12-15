//! Source Map v3 VLQ symbol resolution for `POST /telemetry/exceptions/resolve-stack-trace`
//! (`TelemetrySourceMapService.ts` + `SourceMapResolver.ts`, #14251).
//!
//! Resolves minified JavaScript/TypeScript/symbol-mapped exception stack frames against
//! uploaded source maps in PostgreSQL (`TelemetrySourceMap` + gzip-compressed
//! `TelemetrySourceMapContent`), honoring the caller's `ExceptionItemV3` read scope on
//! `serviceId` and enforcing the per-request byte budget (`SOURCE_MAP_MAX_BYTES_PER_RESOLVE`).

use crate::caller::RequestCaller;
use crate::telemetry_api::authorize_guarded_read;
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_ch::gzip_decompress_bounded;
use ou_wire::copy_safe_json_value;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum stack frames accepted in a single resolve-stack-trace request
/// (`MAX_FRAMES_PER_RESOLVE_REQUEST`).
pub const MAX_FRAMES_PER_RESOLVE_REQUEST: usize = 200;
/// Maximum source map uncompressed size in bytes (50 MiB).
pub const MAX_SOURCE_MAP_SIZE_IN_BYTES: usize = 50 * 1024 * 1024;
/// Number of context lines extracted above and below `highlightLine` in `sourcesContent`.
const SNIPPET_CONTEXT_LINES: usize = 5;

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
    fn unresolved(frame: &MinifiedStackFrame) -> Self {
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

/// Scores how well a normalized bundle path matches a normalized frame file path:
/// exact match yields `usize::MAX / 2`; otherwise counts trailing matching path segments
/// (requiring at least the basename segment to match, ignoring `.map` suffix).
pub fn score_bundle_match(bundle_path: &str, frame_file: &str) -> usize {
    let norm_bundle = normalize_path(bundle_path);
    let norm_bundle = norm_bundle.strip_suffix(".map").unwrap_or(&norm_bundle);
    let norm_frame = normalize_path(frame_file);
    if norm_bundle.is_empty() || norm_frame.is_empty() {
        return 0;
    }
    if norm_bundle == norm_frame {
        return 10_000 + norm_bundle.split('/').count();
    }
    let b_segs: Vec<&str> = norm_bundle.split('/').filter(|s| !s.is_empty()).collect();
    let f_segs: Vec<&str> = norm_frame.split('/').filter(|s| !s.is_empty()).collect();
    let mut matched = 0usize;
    for (b, f) in b_segs.iter().rev().zip(f_segs.iter().rev()) {
        if b == f {
            matched += 1;
        } else {
            break;
        }
    }
    matched
}

// ============================================================================
// Pure-Rust Source Map v3 VLQ Parser & Lookup
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct MappingSegment {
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
    /// 0-based generated line -> sorted segments on that line.
    lines: Vec<Vec<MappingSegment>>,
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
    lines_out: &mut Vec<Vec<MappingSegment>>,
) {
    let mut gen_line = line_offset;
    let mut prev_src: i64 = 0;
    let mut prev_orig_line: i64 = 0;
    let mut prev_orig_col: i64 = 0;
    let mut prev_name: i64 = 0;

    for raw_line in mappings.split(';') {
        if !raw_line.is_empty() {
            if lines_out.len() <= gen_line {
                lines_out.resize_with(gen_line + 1, Vec::new);
            }
            let mut prev_gen_col: i64 = 0;
            let base_col = if gen_line == line_offset {
                col_offset
            } else {
                0
            };
            for raw_seg in raw_line.split(',') {
                if raw_seg.is_empty() {
                    continue;
                }
                let bytes = raw_seg.as_bytes();
                let mut pos = 0;
                let Some(d_gen_col) = decode_vlq_i64(bytes, &mut pos) else {
                    continue;
                };
                prev_gen_col += d_gen_col;
                let gen_col = u32::try_from(prev_gen_col.max(0))
                    .unwrap_or(0)
                    .saturating_add(base_col);

                if pos >= bytes.len() {
                    lines_out[gen_line].push(MappingSegment {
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
                prev_src += d_src;
                prev_orig_line += d_orig_line;
                prev_orig_col += d_orig_col;

                let name_idx = if pos < bytes.len() {
                    if let Some(d_name) = decode_vlq_i64(bytes, &mut pos) {
                        prev_name += d_name;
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

                lines_out[gen_line].push(MappingSegment {
                    gen_col,
                    source_idx,
                    orig_line,
                    orig_col,
                    name_idx,
                });
            }
            lines_out[gen_line].sort_by_key(|s| s.gen_col);
        }
        gen_line += 1;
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
    let root: Value = serde_json::from_str(content).ok()?;
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(3) {
        return None;
    }

    let mut sources: Vec<String> = Vec::new();
    let mut sources_content: Vec<Option<String>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut lines: Vec<Vec<MappingSegment>> = Vec::new();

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
                &mut lines,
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
            &mut lines,
        );
    } else {
        return None;
    }

    Some(ParsedSourceMap {
        normalized_path: normalize_path(bundle_path),
        sources,
        sources_content,
        names,
        lines,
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
    lines: &mut Vec<Vec<MappingSegment>>,
) {
    let source_root = map_obj
        .get("sourceRoot")
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw_sources = map_obj
        .get("sources")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let raw_contents = map_obj
        .get("sourcesContent")
        .and_then(Value::as_array)
        .cloned()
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
            lines,
        );
    }
}

fn extract_source_snippet(content: &str, highlight_line_1based: u32) -> Option<SourceCodeSnippet> {
    if highlight_line_1based == 0 {
        return None;
    }
    let all_lines: Vec<&str> = content.split('\n').collect();
    let idx = (highlight_line_1based as usize).checked_sub(1)?;
    if idx >= all_lines.len() {
        return None;
    }
    let start_idx = idx.saturating_sub(SNIPPET_CONTEXT_LINES);
    let end_idx = (idx + SNIPPET_CONTEXT_LINES + 1).min(all_lines.len());
    let lines: Vec<String> = all_lines[start_idx..end_idx]
        .iter()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    Some(SourceCodeSnippet {
        start_line: (start_idx + 1) as u32,
        lines,
        highlight_line: highlight_line_1based,
    })
}

impl ParsedSourceMap {
    /// Looks up a 1-based generated line & 0-based column in this source map, returning
    /// the resolved frame when a source mapping is found.
    pub fn resolve_frame(&self, frame: &MinifiedStackFrame) -> Option<ResolvedStackFrame> {
        if frame.line_number == 0 {
            return None;
        }
        let gen_line_idx = (frame.line_number as usize).checked_sub(1)?;
        let segs = self.lines.get(gen_line_idx)?;
        if segs.is_empty() {
            return None;
        }
        let target_col = frame.column_number.unwrap_or(0);
        // Greatest lower bound on `gen_col <= target_col`, falling back to first segment on line.
        let pos = segs.partition_point(|s| s.gen_col <= target_col);
        let seg = if pos > 0 { segs[pos - 1] } else { segs[0] };
        let src_idx = seg.source_idx? as usize;
        let orig_file = self.sources.get(src_idx)?.clone();
        if orig_file.is_empty() {
            return None;
        }
        let orig_line_1based = seg.orig_line.saturating_add(1);
        let orig_func = seg
            .name_idx
            .and_then(|ni| self.names.get(ni as usize))
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| {
                if frame.function_name.is_empty() {
                    None
                } else {
                    Some(frame.function_name.clone())
                }
            });
        let snippet = self
            .sources_content
            .get(src_idx)
            .and_then(|opt| opt.as_deref())
            .and_then(|src| extract_source_snippet(src, orig_line_1based));

        Some(ResolvedStackFrame {
            function_name: frame.function_name.clone(),
            file_name: frame.file_name.clone(),
            line_number: frame.line_number,
            column_number: frame.column_number,
            in_app: frame.in_app,
            resolved: true,
            original_file_name: Some(orig_file),
            original_line_number: Some(orig_line_1based),
            original_column_number: Some(seg.orig_col),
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
    for frame in frames {
        let best_map = maps
            .iter()
            .filter_map(|m| {
                let score = score_bundle_match(&m.normalized_path, &frame.file_name);
                (score > 0).then_some((score, m))
            })
            .max_by_key(|(score, _)| *score)
            .map(|(_, m)| m);

        let resolved = best_map.and_then(|m| m.resolve_frame(frame));
        results.push(resolved.unwrap_or_else(|| ResolvedStackFrame::unresolved(frame)));
    }
    results
}

// ============================================================================
// PostgreSQL Source Map Loader (`TelemetrySourceMapService.resolveFramesForService`)
// ============================================================================

struct SourceMapRowMeta {
    id: Uuid,
    bundle_path: String,
    normalized_path: String,
    content_hash: Option<String>,
    size_in_bytes: usize,
    created_at_ms: i64,
}

async fn load_source_map_content(
    pool: &PgPool,
    project_uuid: Uuid,
    service_uuid: Uuid,
    row: &SourceMapRowMeta,
) -> Option<String> {
    // 1. Content-addressed gzip store (`TelemetrySourceMapContent`, #12293).
    if let Some(ref hash) = row.content_hash {
        if !hash.is_empty() {
            if let Ok(Some(c_row)) = sqlx::query(
                r#"SELECT "compressedContent"
                   FROM "TelemetrySourceMapContent"
                   WHERE "projectId" = $1
                     AND "serviceId" = $2
                     AND "contentHash" = $3
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_uuid)
            .bind(service_uuid)
            .bind(hash)
            .fetch_optional(pool)
            .await
            {
                if let Ok(compressed) = c_row.try_get::<Vec<u8>, _>("compressedContent") {
                    if let Ok(raw) =
                        gzip_decompress_bounded(&compressed, MAX_SOURCE_MAP_SIZE_IN_BYTES)
                    {
                        if let Ok(text) = String::from_utf8(raw) {
                            return Some(text);
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback to inline `TelemetrySourceMap.content` column.
    if let Ok(Some(inline_row)) = sqlx::query(
        r#"SELECT content FROM "TelemetrySourceMap"
           WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(row.id)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    {
        if let Ok(Some(text)) = inline_row.try_get::<Option<String>, _>("content") {
            if !text.is_empty() {
                return Some(text);
            }
        }
    }

    None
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
    let unresolved_all = || ResolveStackTraceResult {
        frames: frames.iter().map(ResolvedStackFrame::unresolved).collect(),
        resolved_count: 0,
        source_map_count: 0,
        source_maps_skipped_for_size: 0,
    };

    if service_version.trim().is_empty() || frames.is_empty() {
        return unresolved_all();
    }
    let Some(pool) = pg_pool else {
        return unresolved_all();
    };
    let (Ok(project_uuid), Ok(service_uuid)) = (
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(service_id.trim()),
    ) else {
        return unresolved_all();
    };

    let rows = match sqlx::query(
        r#"SELECT _id, "bundlePath", "contentHash", "sizeInBytes", "createdAt"
           FROM "TelemetrySourceMap"
           WHERE "projectId" = $1
             AND "serviceId" = $2
             AND "serviceVersion" = $3
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1000"#,
    )
    .bind(project_uuid)
    .bind(service_uuid)
    .bind(service_version)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(
                error = %err,
                service_id,
                service_version,
                "TelemetrySourceMap lookup failed; returning unresolved frames"
            );
            return unresolved_all();
        }
    };

    // Newest-first deduplication by normalized bundlePath.
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut deduped: Vec<SourceMapRowMeta> = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let bundle_path: String = row.try_get("bundlePath").unwrap_or_default();
        if bundle_path.trim().is_empty() {
            continue;
        }
        let normalized_path = normalize_path(&bundle_path);
        if !seen_paths.insert(normalized_path.clone()) {
            continue;
        }
        let content_hash: Option<String> = row.try_get("contentHash").ok().flatten();
        let size_in_bytes = row
            .try_get::<Option<i32>, _>("sizeInBytes")
            .ok()
            .flatten()
            .and_then(|s| usize::try_from(s).ok())
            .unwrap_or(0);
        let created_at_ms = row
            .try_get::<DateTime<Utc>, _>("createdAt")
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0);
        deduped.push(SourceMapRowMeta {
            id,
            bundle_path,
            normalized_path,
            content_hash,
            size_in_bytes,
            created_at_ms,
        });
    }

    let source_map_count = deduped.len();
    if source_map_count == 0 {
        return unresolved_all();
    }

    // Score maps against the input frames, keeping only maps matching at least one frame.
    let mut scored: Vec<(usize, &SourceMapRowMeta)> = deduped
        .iter()
        .filter_map(|meta| {
            let best_score = frames
                .iter()
                .map(|f| score_bundle_match(&meta.normalized_path, &f.file_name))
                .max()
                .unwrap_or(0);
            (best_score > 0).then_some((best_score, meta))
        })
        .collect();

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.created_at_ms.cmp(&a.1.created_at_ms))
    });

    // Enforce byte budget (`SourceMapMaxBytesPerResolve`), always attempting the best match.
    let mut selected: Vec<&SourceMapRowMeta> = Vec::new();
    let mut budget_used: usize = 0;
    let mut skipped_for_size: usize = 0;

    for (_, meta) in scored {
        if budget_used.saturating_add(meta.size_in_bytes) > max_bytes_budget && !selected.is_empty()
        {
            skipped_for_size += 1;
            continue;
        }
        budget_used = budget_used.saturating_add(meta.size_in_bytes);
        selected.push(meta);
    }

    let mut parsed_maps: Vec<ParsedSourceMap> = Vec::with_capacity(selected.len());
    let mut by_hash_cache: HashMap<String, String> = HashMap::new();
    for meta in selected {
        let content_opt = if let Some(ref h) = meta.content_hash {
            if let Some(cached) = by_hash_cache.get(h) {
                Some(cached.clone())
            } else {
                let loaded = load_source_map_content(pool, project_uuid, service_uuid, meta).await;
                if let Some(ref text) = loaded {
                    by_hash_cache.insert(h.clone(), text.clone());
                }
                loaded
            }
        } else {
            load_source_map_content(pool, project_uuid, service_uuid, meta).await
        };

        if let Some(content) = content_opt {
            if let Some(parsed) = parse_source_map(&meta.bundle_path, &content) {
                parsed_maps.push(parsed);
            }
        }
    }

    let resolved_frames = resolve_frames_with_maps(frames, &parsed_maps);
    let resolved_count = resolved_frames.iter().filter(|f| f.resolved).count();

    ResolveStackTraceResult {
        frames: resolved_frames,
        resolved_count,
        source_map_count,
        source_maps_skipped_for_size: skipped_for_size,
    }
}

/// Axum handler for `POST /telemetry/exceptions/resolve-stack-trace` matching Node's
/// `TelemetryAPI.ts`.
pub(crate) async fn resolve_stack_trace_handler(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "ExceptionItemV3",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let service_id = body
        .get("serviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("serviceId is required".into()))?
        .to_string();
    if Uuid::parse_str(&service_id).is_err() {
        return Err(AnalyticsApiError::BadData(
            "serviceId must be a valid UUID".into(),
        ));
    }

    let service_version = body
        .get("serviceVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("serviceVersion is required".into()))?
        .to_string();

    let raw_frames = body
        .get("frames")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AnalyticsApiError::BadData("frames must be an array of stack frames".into())
        })?;

    if raw_frames.len() > MAX_FRAMES_PER_RESOLVE_REQUEST {
        return Err(AnalyticsApiError::BadData(format!(
            "frames must contain at most {MAX_FRAMES_PER_RESOLVE_REQUEST} stack frames."
        )));
    }

    let frames = sanitize_minified_stack_frames(raw_frames);

    // A service whose exceptions the caller may not read answers identically to a service
    // with no source maps: every frame left unresolved, never disclosing map existence.
    let result = if scope.is_readable(&service_id) {
        resolve_frames_for_service(
            state.pg_pool(),
            &project_id,
            &service_id,
            &service_version,
            &frames,
            state.source_map_max_bytes(),
        )
        .await
    } else {
        ResolveStackTraceResult {
            frames: frames.iter().map(ResolvedStackFrame::unresolved).collect(),
            resolved_count: 0,
            source_map_count: 0,
            source_maps_skipped_for_size: 0,
        }
    };

    Ok((StatusCode::OK, Json(result)).into_response())
}
