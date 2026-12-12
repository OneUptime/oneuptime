//! Bounded pure-Rust ZIP & EPUB 2/3 parser, strict allow-list HTML sanitizer,
//! and stale-while-revalidate `BookStore` powering `/books/:slug/content.json`
//! (`packages/Home/Utils/Books/*`, `#13771`).

use crate::catalog::{home_catalog, BookDefinition, BookLicense};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use flate2::read::DeflateDecoder;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const BOOK_PAYLOAD_VERSION: u32 = 1;
pub const CONTENTS_SECTION_ID: &str = "contents";

/// Bounds enforced when decoding untrusted ZIP/EPUB archives.
#[derive(Debug, Clone, Copy)]
pub struct EpubLimits {
    pub max_archive_bytes: usize,
    pub max_entries: usize,
    pub max_entry_bytes: usize,
    pub max_sections: usize,
    pub max_section_html_bytes: usize,
}

impl Default for EpubLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: 25 * 1024 * 1024,
            max_entries: 2000,
            max_entry_bytes: 4 * 1024 * 1024,
            max_sections: 400,
            max_section_html_bytes: 1024 * 1024,
        }
    }
}

/// Errors returned while parsing a ZIP or EPUB archive.
#[derive(Debug, thiserror::Error)]
pub enum BookError {
    #[error("zip error: {0}")]
    Zip(String),
    #[error("epub error: {0}")]
    Epub(String),
    #[error("book unavailable: {0}")]
    Unavailable(String),
}

// ============================================================================
// Pure-Rust Bounded ZIP Reader (`Utils/Books/Zip.ts`)
// ============================================================================

#[derive(Debug, Clone)]
struct ZipEntryMeta {
    method: u16,
    crc32: u32,
    compressed_size: usize,
    uncompressed_size: usize,
    local_header_offset: usize,
}

/// In-memory bounded ZIP archive reader supporting stored (0) and raw deflate (8).
#[derive(Debug)]
pub struct ZipArchive {
    data: Vec<u8>,
    entries: HashMap<String, ZipEntryMeta>,
    max_entry_bytes: usize,
}

/// Normalizes a ZIP path, rejecting path traversal (`..`), absolute paths, and backslashes.
pub fn normalize_zip_path(raw: &str) -> Result<String, BookError> {
    let replaced = raw.replace('\\', "/");
    if replaced.starts_with('/') {
        return Err(BookError::Zip(format!("absolute zip path: {raw}")));
    }
    let mut parts = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(BookError::Zip(format!(
                    "path traversal in zip entry: {raw}"
                )))
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16, BookError> {
    let slice = buf
        .get(off..off + 2)
        .ok_or_else(|| BookError::Zip("truncated u16".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, BookError> {
    let slice = buf
        .get(off..off + 4)
        .ok_or_else(|| BookError::Zip("truncated u32".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

impl ZipArchive {
    /// Parses the ZIP central directory within `limits`.
    pub fn open(bytes: Vec<u8>, limits: EpubLimits) -> Result<Self, BookError> {
        if bytes.len() > limits.max_archive_bytes {
            return Err(BookError::Zip(format!(
                "archive {} bytes exceeds limit {}",
                bytes.len(),
                limits.max_archive_bytes
            )));
        }
        if bytes.len() < 22 {
            return Err(BookError::Zip("archive too small".to_string()));
        }

        // Locate End-Of-Central-Directory (0x06054b50) within last 65557 bytes.
        let search_start = bytes.len().saturating_sub(65_557);
        let mut eocd_off = None;
        for i in (search_start..=bytes.len() - 22).rev() {
            if bytes[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
                eocd_off = Some(i);
                break;
            }
        }
        let eocd = eocd_off.ok_or_else(|| BookError::Zip("missing EOCD signature".to_string()))?;
        let entry_count = usize::from(read_u16_le(&bytes, eocd + 10)?);
        if entry_count > limits.max_entries {
            return Err(BookError::Zip(format!(
                "archive has {entry_count} entries, limit is {}",
                limits.max_entries
            )));
        }
        let cd_size = read_u32_le(&bytes, eocd + 12)? as usize;
        let cd_offset = read_u32_le(&bytes, eocd + 16)? as usize;
        if cd_offset.saturating_add(cd_size) > bytes.len() {
            return Err(BookError::Zip(
                "central directory out of bounds".to_string(),
            ));
        }

        let mut entries = HashMap::with_capacity(entry_count);
        let mut pos = cd_offset;
        for _ in 0..entry_count {
            if pos + 46 > bytes.len() || bytes[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
                return Err(BookError::Zip(
                    "invalid central directory entry".to_string(),
                ));
            }
            let method = read_u16_le(&bytes, pos + 10)?;
            let crc32 = read_u32_le(&bytes, pos + 16)?;
            let compressed_size = read_u32_le(&bytes, pos + 20)? as usize;
            let uncompressed_size = read_u32_le(&bytes, pos + 24)? as usize;
            let name_len = usize::from(read_u16_le(&bytes, pos + 28)?);
            let extra_len = usize::from(read_u16_le(&bytes, pos + 30)?);
            let comment_len = usize::from(read_u16_le(&bytes, pos + 32)?);
            let local_header_offset = read_u32_le(&bytes, pos + 42)? as usize;

            let name_end = pos + 46 + name_len;
            let name_bytes = bytes
                .get(pos + 46..name_end)
                .ok_or_else(|| BookError::Zip("truncated entry name".to_string()))?;
            let raw_name = String::from_utf8_lossy(name_bytes);
            if !raw_name.ends_with('/') {
                let norm = normalize_zip_path(&raw_name)?;
                if uncompressed_size > limits.max_entry_bytes {
                    return Err(BookError::Zip(format!(
                        "entry {norm} size {uncompressed_size} exceeds limit"
                    )));
                }
                entries.insert(
                    norm,
                    ZipEntryMeta {
                        method,
                        crc32,
                        compressed_size,
                        uncompressed_size,
                        local_header_offset,
                    },
                );
            }
            pos = name_end + extra_len + comment_len;
        }

        Ok(Self {
            data: bytes,
            entries,
            max_entry_bytes: limits.max_entry_bytes,
        })
    }

    /// Reads and verifies an entry by normalized archive path.
    pub fn read_entry(&self, path: &str) -> Result<Vec<u8>, BookError> {
        let norm = normalize_zip_path(path)?;
        let meta = self
            .entries
            .get(&norm)
            .ok_or_else(|| BookError::Zip(format!("missing zip entry: {norm}")))?;
        let off = meta.local_header_offset;
        if off + 30 > self.data.len() || self.data[off..off + 4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(BookError::Zip(format!("invalid local header for {norm}")));
        }
        let name_len = usize::from(read_u16_le(&self.data, off + 26)?);
        let extra_len = usize::from(read_u16_le(&self.data, off + 28)?);
        let data_start = off + 30 + name_len + extra_len;
        let data_end = data_start.saturating_add(meta.compressed_size);
        let compressed = self
            .data
            .get(data_start..data_end)
            .ok_or_else(|| BookError::Zip(format!("truncated data for {norm}")))?;

        let decoded = match meta.method {
            0 => compressed.to_vec(),
            8 => {
                let mut decoder = DeflateDecoder::new(compressed);
                let mut out = Vec::with_capacity(meta.uncompressed_size.min(self.max_entry_bytes));
                let mut limited = decoder.by_ref().take((self.max_entry_bytes + 1) as u64);
                limited
                    .read_to_end(&mut out)
                    .map_err(|e| BookError::Zip(format!("inflate failed for {norm}: {e}")))?;
                if out.len() > self.max_entry_bytes {
                    return Err(BookError::Zip(format!(
                        "inflated entry {norm} exceeded byte limit"
                    )));
                }
                out
            }
            other => {
                return Err(BookError::Zip(format!(
                    "unsupported compression method {other} for {norm}"
                )));
            }
        };

        if crc32fast::hash(&decoded) != meta.crc32 {
            return Err(BookError::Zip(format!("CRC-32 mismatch for {norm}")));
        }
        Ok(decoded)
    }

    /// Reads an entry as UTF-8 text.
    pub fn read_text(&self, path: &str) -> Result<String, BookError> {
        let bytes = self.read_entry(path)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

// ============================================================================
// EPUB 2/3 Parser & Strict Allow-List HTML Sanitizer (`Epub.ts`, `BookHtml.ts`)
// ============================================================================

/// Book chapter/section payload served to the `/books` in-page reader.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BookSection {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub html: String,
    pub words: usize,
}

/// Nested TOC entry for the `/books` reader.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BookTocEntry {
    pub label: String,
    pub section_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor_id: Option<String>,
    pub children: Vec<BookTocEntry>,
}

/// Extracted OPF publication metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookMetadata {
    pub title: String,
    pub creator: String,
    pub publisher: String,
    pub language: String,
    pub description: String,
    pub identifier: String,
    pub modified: String,
}

/// Complete parsed EPUB publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEpub {
    pub metadata: BookMetadata,
    pub sections: Vec<BookSection>,
    pub toc: Vec<BookTocEntry>,
}

/// Public JSON payload returned by `GET /books/:slug/content.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BookPayload {
    pub version: u32,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub publisher: String,
    pub language: String,
    pub modified: String,
    pub cover_url: String,
    pub site_url: String,
    pub epub_url: String,
    pub pdf_url: String,
    pub license: BookLicense,
    pub sections: Vec<BookSection>,
    pub toc: Vec<BookTocEntry>,
}

/// Cached serialized book response with precomputed ETag.
#[derive(Debug, Clone)]
pub struct LoadedBook {
    pub payload: BookPayload,
    pub json: String,
    pub etag: String,
    pub loaded_at_ms: u64,
}

/// Extracts an attribute value (`attr="val"` or `attr='val'`) from a tag open snippet.
fn extract_xml_attr(tag_body: &str, attr_name: &str) -> Option<String> {
    let lower = tag_body.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find(&needle) {
        let idx = search + rel;
        let before_ok = idx == 0
            || lower.as_bytes()[idx - 1].is_ascii_whitespace()
            || lower.as_bytes()[idx - 1] == b'<';
        let after = idx + needle.len();
        if before_ok {
            let rest = tag_body[after..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val_rest = after_eq.trim_start();
                if let Some(q) = val_rest.chars().next().filter(|&c| c == '"' || c == '\'') {
                    if let Some(end_q) = val_rest[1..].find(q) {
                        return Some(decode_xml_entities(&val_rest[1..1 + end_q]));
                    }
                }
            }
        }
        search = after;
    }
    None
}

fn decode_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn escape_attr_value(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Extracts the inner text of the first matching XML tag (e.g. `dc:title`, `title`, `h1`).
fn extract_first_tag_text(xml: &str, tag_names: &[&str]) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    for tag in tag_names {
        let open_pat = format!("<{}", tag.to_ascii_lowercase());
        let close_pat = format!("</{}>", tag.to_ascii_lowercase());
        if let Some(start) = lower.find(&open_pat) {
            let after_open = start + open_pat.len();
            if let Some(gt) = lower[after_open..].find('>') {
                let content_start = after_open + gt + 1;
                if let Some(close_rel) = lower[content_start..].find(&close_pat) {
                    let raw = &xml[content_start..content_start + close_rel];
                    let stripped = strip_all_tags(raw);
                    let norm = collapse_whitespace(&decode_xml_entities(&stripped));
                    if !norm.is_empty() {
                        return Some(norm);
                    }
                }
            }
        }
    }
    None
}

fn strip_all_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn derive_section_id(rel_path: &str) -> String {
    let without_ext = rel_path.rsplit_once('.').map_or(rel_path, |(base, _)| base);
    let mut id = String::new();
    for ch in without_ext.chars() {
        if ch.is_ascii_alphanumeric() {
            id.push(ch.to_ascii_lowercase());
        }
    }
    if id.is_empty() {
        "section".to_string()
    } else {
        id
    }
}

fn join_epub_path(base_dir: &str, href: &str) -> Result<String, BookError> {
    let without_frag = href.split('#').next().unwrap_or(href);
    let combined = if base_dir.is_empty() {
        without_frag.to_string()
    } else {
        format!("{base_dir}/{without_frag}")
    };
    normalize_zip_path(&combined)
}

/// Strictly sanitizes book chapter XHTML using an explicit allow-list of prose tags and
/// `bk-` namespaced anchor IDs. Drops `<script>`, `<style>`, `<iframe>`, `<object>`, and unsafe URLs.
pub fn sanitize_book_html(raw_xhtml: &str) -> (String, usize) {
    // Extract <body>...</body> when present.
    let lower = raw_xhtml.to_ascii_lowercase();
    let body_slice = if let Some(b_start) = lower.find("<body") {
        if let Some(gt) = lower[b_start..].find('>') {
            let content_start = b_start + gt + 1;
            let content_end = lower[content_start..]
                .rfind("</body>")
                .map_or(raw_xhtml.len(), |r| content_start + r);
            &raw_xhtml[content_start..content_end]
        } else {
            raw_xhtml
        }
    } else {
        raw_xhtml
    };

    const ALLOWED_TAGS: &[&str] = &[
        "p",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "blockquote",
        "pre",
        "code",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "em",
        "strong",
        "b",
        "i",
        "u",
        "s",
        "small",
        "sub",
        "sup",
        "br",
        "hr",
        "span",
        "div",
        "section",
        "article",
        "aside",
        "header",
        "footer",
        "figure",
        "figcaption",
        "table",
        "thead",
        "tbody",
        "tfoot",
        "tr",
        "th",
        "td",
        "caption",
        "a",
    ];
    const DROP_CONTENT_TAGS: &[&str] = &["script", "style", "iframe", "object", "embed", "svg"];

    let mut out = String::with_capacity(body_slice.len());
    let mut plain_words = String::new();
    let mut drop_depth: Option<&str> = None;
    let bytes = body_slice.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(rel_end) = body_slice[i + 1..].find('>') else {
                break;
            };
            let tag_raw = &body_slice[i + 1..i + 1 + rel_end];
            i += rel_end + 2;

            let trimmed = tag_raw.trim();
            if trimmed.starts_with('!') || trimmed.starts_with('?') {
                continue;
            }
            let is_close = trimmed.starts_with('/');
            let is_self_close = trimmed.ends_with('/');
            let inner = trimmed.trim_start_matches('/').trim_end_matches('/').trim();
            let tag_name = inner
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();

            if let Some(dropping) = drop_depth {
                if is_close && tag_name == dropping {
                    drop_depth = None;
                }
                continue;
            }
            let dropped = DROP_CONTENT_TAGS
                .iter()
                .copied()
                .find(|&t| !is_close && t == tag_name);
            if let Some(dropped) = dropped {
                // A self-closing `<script/>` has no content to drop.
                if !is_self_close {
                    drop_depth = Some(dropped);
                }
                continue;
            }
            if !ALLOWED_TAGS.contains(&tag_name.as_str()) {
                continue;
            }
            if is_close {
                out.push_str(&format!("</{tag_name}>"));
                continue;
            }

            // Build sanitized start tag with allow-listed attributes.
            let mut attrs = String::new();
            if let Some(id_val) = extract_xml_attr(inner, "id") {
                let safe_id: String = id_val
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                if !safe_id.is_empty() {
                    attrs.push_str(&format!(" id=\"bk-{safe_id}\""));
                }
            }
            if tag_name == "a" {
                if let Some(href) = extract_xml_attr(inner, "href") {
                    let h = href.trim();
                    if h.starts_with("https://") || h.starts_with("http://") {
                        attrs.push_str(&format!(
                            " href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\"",
                            escape_attr_value(h)
                        ));
                    } else if let Some(frag) = h.strip_prefix('#') {
                        let safe_frag: String = frag
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                            .collect();
                        if !safe_frag.is_empty() {
                            attrs.push_str(&format!(" href=\"#bk-{safe_frag}\""));
                        }
                    }
                }
            }
            if is_self_close || tag_name == "br" || tag_name == "hr" {
                out.push_str(&format!("<{tag_name}{attrs}/>"));
            } else {
                out.push_str(&format!("<{tag_name}{attrs}>"));
            }
        } else {
            let next_lt = body_slice[i..].find('<').map_or(bytes.len(), |r| i + r);
            if drop_depth.is_none() {
                let text = &body_slice[i..next_lt];
                out.push_str(text);
                plain_words.push_str(&decode_xml_entities(text));
                plain_words.push(' ');
            }
            i = next_lt;
        }
    }

    let word_count = plain_words.split_whitespace().count();
    (out.trim().to_string(), word_count)
}

/// Parses an EPUB 2/3 archive bytes into metadata, sanitized sections, and TOC.
pub fn parse_epub(bytes: Vec<u8>, limits: EpubLimits) -> Result<ParsedEpub, BookError> {
    let zip = ZipArchive::open(bytes, limits)?;
    let container_xml = zip.read_text("META-INF/container.xml")?;
    let opf_path = extract_xml_attr(&container_xml, "full-path")
        .ok_or_else(|| BookError::Epub("container.xml missing rootfile full-path".to_string()))?;
    let opf_norm = normalize_zip_path(&opf_path)?;
    let opf_dir = opf_norm.rsplit_once('/').map_or("", |(dir, _)| dir);
    let opf_xml = zip.read_text(&opf_norm)?;

    let metadata = BookMetadata {
        title: extract_first_tag_text(&opf_xml, &["dc:title", "title"]).unwrap_or_default(),
        creator: extract_first_tag_text(&opf_xml, &["dc:creator", "creator"]).unwrap_or_default(),
        publisher: extract_first_tag_text(&opf_xml, &["dc:publisher", "publisher"])
            .unwrap_or_default(),
        language: extract_first_tag_text(&opf_xml, &["dc:language", "language"])
            .unwrap_or_default(),
        description: extract_first_tag_text(&opf_xml, &["dc:description", "description"])
            .unwrap_or_default(),
        identifier: extract_first_tag_text(&opf_xml, &["dc:identifier", "identifier"])
            .unwrap_or_default(),
        modified: extract_first_tag_text(&opf_xml, &["meta"]).unwrap_or_default(),
    };

    // Parse manifest `<item id="..." href="..." media-type="..." properties="..."/>`
    let mut manifest: HashMap<String, (String, String, String)> = HashMap::new();
    let mut scan = 0usize;
    while let Some(rel) = opf_xml[scan..].find("<item") {
        let start = scan + rel;
        let Some(end_rel) = opf_xml[start..].find('>') else {
            break;
        };
        let tag = &opf_xml[start..start + end_rel + 1];
        scan = start + end_rel + 1;
        if !tag.starts_with("<item ") && !tag.starts_with("<item\n") && !tag.starts_with("<item\t")
        {
            continue;
        }
        if let (Some(id), Some(href)) = (extract_xml_attr(tag, "id"), extract_xml_attr(tag, "href"))
        {
            let media_type = extract_xml_attr(tag, "media-type").unwrap_or_default();
            let properties = extract_xml_attr(tag, "properties").unwrap_or_default();
            if let Ok(full_path) = join_epub_path(opf_dir, &href) {
                manifest.insert(id, (full_path, media_type, properties));
            }
        }
    }

    // Parse spine `<itemref idref="..."/>`
    let mut spine_ids = Vec::new();
    let mut spine_scan = 0usize;
    while let Some(rel) = opf_xml[spine_scan..].find("<itemref") {
        let start = spine_scan + rel;
        let Some(end_rel) = opf_xml[start..].find('>') else {
            break;
        };
        let tag = &opf_xml[start..start + end_rel + 1];
        spine_scan = start + end_rel + 1;
        if let Some(idref) = extract_xml_attr(tag, "idref") {
            spine_ids.push(idref);
        }
    }

    if spine_ids.is_empty() {
        return Err(BookError::Epub(
            "OPF spine has no itemref entries".to_string(),
        ));
    }
    if spine_ids.len() > limits.max_sections {
        return Err(BookError::Epub(format!(
            "EPUB has {} sections, limit is {}",
            spine_ids.len(),
            limits.max_sections
        )));
    }

    let mut sections = Vec::new();
    let mut toc = Vec::new();
    for idref in spine_ids {
        let Some((path, media_type, properties)) = manifest.get(&idref) else {
            continue;
        };
        if media_type != "application/xhtml+xml" && media_type != "text/html" {
            continue;
        }
        let raw_xhtml = zip.read_text(path)?;
        if raw_xhtml.len() > limits.max_section_html_bytes {
            return Err(BookError::Epub(format!(
                "section {path} exceeds max HTML size"
            )));
        }
        let is_nav = properties.split_whitespace().any(|p| p == "nav");
        let section_id = if is_nav {
            CONTENTS_SECTION_ID.to_string()
        } else {
            derive_section_id(path)
        };
        let title = extract_first_tag_text(&raw_xhtml, &["h1", "title"])
            .unwrap_or_else(|| section_id.clone());
        let (html, words) = sanitize_book_html(&raw_xhtml);
        let kind = if is_nav { "contents" } else { "text" }.to_string();

        if !is_nav {
            toc.push(BookTocEntry {
                label: title.clone(),
                section_id: section_id.clone(),
                anchor_id: None,
                children: Vec::new(),
            });
        }
        sections.push(BookSection {
            id: section_id,
            kind,
            title: title.clone(),
            label: title,
            number: None,
            part: None,
            html,
            words,
        });
    }

    Ok(ParsedEpub {
        metadata,
        sections,
        toc,
    })
}

/// Builds the public `BookPayload` combining catalog metadata + parsed EPUB content.
pub fn build_book_payload(book: &BookDefinition, parsed: ParsedEpub) -> BookPayload {
    BookPayload {
        version: BOOK_PAYLOAD_VERSION,
        slug: book.slug.clone(),
        title: if parsed.metadata.title.is_empty() {
            book.title.clone()
        } else {
            parsed.metadata.title
        },
        subtitle: if parsed.metadata.description.is_empty() {
            book.subtitle.clone()
        } else {
            parsed.metadata.description
        },
        author: if parsed.metadata.creator.is_empty() {
            book.author.clone()
        } else {
            parsed.metadata.creator
        },
        publisher: if parsed.metadata.publisher.is_empty() {
            book.publisher.clone()
        } else {
            parsed.metadata.publisher
        },
        language: if parsed.metadata.language.is_empty() {
            book.language.clone()
        } else {
            parsed.metadata.language
        },
        modified: parsed.metadata.modified,
        cover_url: book.cover_path.clone(),
        site_url: book.site_url.clone(),
        epub_url: book.epub_url.clone(),
        pdf_url: book.pdf_url.clone(),
        license: book.license.clone(),
        sections: parsed.sections,
        toc: parsed.toc,
    }
}

// ============================================================================
// Stale-While-Revalidate BookStore & Route Handler (`BookStore.ts`, `BookContentRoute.ts`)
// ============================================================================

/// Async EPUB byte fetcher (injectable in tests; defaults to bounded `reqwest` HTTP download).
pub type BookArchiveFetcher = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, BookError>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Default)]
struct BookCacheEntry {
    loaded: Option<LoadedBook>,
    /// When the last load failed and why, until a load succeeds.
    last_failure: Option<(u64, String)>,
}

/// In-memory SWR cache for parsed books.
pub struct BookStore {
    fetcher: BookArchiveFetcher,
    limits: EpubLimits,
    fresh_for_ms: u64,
    retry_after_failure_ms: u64,
    cache: Mutex<HashMap<String, BookCacheEntry>>,
}

impl std::fmt::Debug for BookStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BookStore")
            .field("fresh_for_ms", &self.fresh_for_ms)
            .finish()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn map_book_net_err(err: reqwest::Error) -> BookError {
    BookError::Unavailable(err.to_string())
}

/// Builds the bounded HTTP EPUB fetcher used by [`BookStore::new_http`].
pub fn http_epub_fetcher(max_bytes: usize) -> BookArchiveFetcher {
    Arc::new(move |url: String| {
        Box::pin(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(map_book_net_err)?;
            let resp = client
                .get(&url)
                .header(
                    header::ACCEPT,
                    "application/epub+zip, application/octet-stream;q=0.9",
                )
                .header(
                    header::USER_AGENT,
                    "OneUptime-Home (+https://oneuptime.com/books)",
                )
                .send()
                .await
                .map_err(map_book_net_err)?;
            if !resp.status().is_success() {
                return Err(BookError::Unavailable(format!(
                    "Fetching {url} returned HTTP {}",
                    resp.status()
                )));
            }
            if resp
                .content_length()
                .is_some_and(|len| len as usize > max_bytes)
            {
                return Err(BookError::Unavailable(
                    "The book exceeds the maximum allowed byte limit.".to_string(),
                ));
            }
            let bytes = resp.bytes().await.map_err(map_book_net_err)?;
            if bytes.len() > max_bytes {
                return Err(BookError::Unavailable(
                    "The book exceeded the byte limit while downloading.".to_string(),
                ));
            }
            Ok(bytes.to_vec())
        })
    })
}

impl BookStore {
    /// Creates a production `BookStore` fetching EPUBs over bounded HTTP.
    pub fn new_http() -> Self {
        Self::with_fetcher(
            http_epub_fetcher(20 * 1024 * 1024),
            EpubLimits::default(),
            3_600_000,
            60_000,
        )
    }

    /// Creates a `BookStore` with a custom fetcher and TTLs (ideal for unit tests).
    pub fn with_fetcher(
        fetcher: BookArchiveFetcher,
        limits: EpubLimits,
        fresh_for_ms: u64,
        retry_after_failure_ms: u64,
    ) -> Self {
        Self {
            fetcher,
            limits,
            fresh_for_ms,
            retry_after_failure_ms,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Loads or serves a cached book by slug. Returns `Ok(None)` for unknown slugs.
    pub async fn get_book(&self, slug: &str) -> Result<Option<LoadedBook>, BookError> {
        let Some(book) = home_catalog().book_by_slug(slug) else {
            return Ok(None);
        };
        let now = now_ms();
        {
            let guard = self.cache.lock();
            if let Some(entry) = guard.get(slug) {
                let backing_off = entry.last_failure.as_ref().filter(|(failed_at, _)| {
                    now.saturating_sub(*failed_at) < self.retry_after_failure_ms
                });
                if let Some(ref loaded) = entry.loaded {
                    if now.saturating_sub(loaded.loaded_at_ms) < self.fresh_for_ms {
                        return Ok(Some(loaded.clone()));
                    }
                    // Stale copy: serve immediately if within failure backoff.
                    if backing_off.is_some() {
                        return Ok(Some(loaded.clone()));
                    }
                } else if let Some((_, error)) = backing_off {
                    return Err(BookError::Unavailable(error.clone()));
                }
            }
        }

        match (self.fetcher)(book.epub_url.clone()).await {
            Ok(bytes) => {
                let parsed = parse_epub(bytes, self.limits)?;
                let payload = build_book_payload(book, parsed);
                // Strings, numbers and lists of them always serialize.
                let json = serde_json::to_string(&payload).unwrap_or_default();
                let digest = Sha256::digest(json.as_bytes());
                let etag = format!("\"{}\"", &URL_SAFE_NO_PAD.encode(digest)[..32]);
                let loaded = LoadedBook {
                    payload,
                    json,
                    etag,
                    loaded_at_ms: now_ms(),
                };
                let mut guard = self.cache.lock();
                let entry = guard.entry(slug.to_string()).or_default();
                entry.loaded = Some(loaded.clone());
                entry.last_failure = None;
                Ok(Some(loaded))
            }
            Err(err) => {
                let mut guard = self.cache.lock();
                let entry = guard.entry(slug.to_string()).or_default();
                entry.last_failure = Some((now_ms(), err.to_string()));
                if let Some(ref stale) = entry.loaded {
                    return Ok(Some(stale.clone()));
                }
                Err(BookError::Unavailable(err.to_string()))
            }
        }
    }

    /// Handles `GET /books/:slug/content.json` with ETag/304 & error responses.
    pub async fn handle_content_request(&self, slug: &str, headers: &HeaderMap) -> Response {
        let Some(book) = home_catalog().book_by_slug(slug) else {
            return book_json_error(
                StatusCode::NOT_FOUND,
                serde_json::json!({ "error": "No book with that name." }),
                None,
            );
        };

        let loaded = match self.get_book(slug).await {
            Ok(Some(book_data)) => book_data,
            _ => {
                return book_json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    serde_json::json!({
                        "error": format!("{} is temporarily unavailable here.", book.title),
                        "readOnlineUrl": book.site_url,
                    }),
                    Some("60"),
                );
            }
        };

        let inm = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok());
        let cache_headers = [
            (
                header::CACHE_CONTROL,
                "public, max-age=300, stale-while-revalidate=86400",
            ),
            (
                header::HeaderName::from_static("x-content-type-options"),
                "nosniff",
            ),
            (header::ETAG, loaded.etag.as_str()),
        ];
        if etag_matches(inm, &loaded.etag) {
            return (StatusCode::NOT_MODIFIED, cache_headers).into_response();
        }
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            cache_headers,
            loaded.json,
        )
            .into_response()
    }
}

fn etag_matches(header_val: Option<&str>, etag: &str) -> bool {
    let Some(raw) = header_val else {
        return false;
    };
    raw.split(',').any(|cand| {
        let stripped = cand.trim().strip_prefix("W/").unwrap_or(cand.trim());
        stripped == "*" || stripped == etag
    })
}

fn book_json_error(
    status: StatusCode,
    payload: serde_json::Value,
    retry_after: Option<&str>,
) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::HeaderName::from_static("x-content-type-options"),
                "nosniff",
            ),
        ],
        retry_after.map(|seconds| [(header::RETRY_AFTER, seconds)]),
        payload.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::joined;
    use axum::http::HeaderValue;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::io::Write;

    /// Helper that builds a valid uncompressed or deflated ZIP archive in memory.
    fn build_test_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in files {
            let local_off = out.len() as u32;
            let crc = crc32fast::hash(data);
            let (method, payload): (u16, Vec<u8>) = if *deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                let _ = enc.write_all(data);
                (8, enc.finish().unwrap_or_default())
            } else {
                (0, data.to_vec())
            };
            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            // Central directory header
            central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_off.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_off = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        // EOCD
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn minimal_epub_bytes() -> Vec<u8> {
        let container = br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
        let opf = br#"<?xml version="1.0"?><package><metadata><dc:title>Back to Metal</dc:title><dc:creator>Nawaz</dc:creator></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="ch1" href="ch01.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="nav"/><itemref idref="ch1"/></spine></package>"#;
        let nav = br#"<html><body><h1>Contents</h1><ul><li><a href="ch01.xhtml">Ch 1</a></li></ul></body></html>"#;
        let ch1 = br##"<html><body><h1 id="intro">Chapter One</h1><script>alert(1)</script><p>Hello <a href="https://oneuptime.com">link</a> and <a href="javascript:alert(1)">bad</a> and <a href="#intro">top</a>.</p></body></html>"##;
        build_test_zip(&[
            ("META-INF/container.xml", container, false),
            ("OEBPS/content.opf", opf, true),
            ("OEBPS/nav.xhtml", nav, true),
            ("OEBPS/ch01.xhtml", ch1, true),
        ])
    }

    #[test]
    fn zip_epub_parser_and_html_sanitizer_enforce_security_bounds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(normalize_zip_path("/abs").is_err());
        assert!(normalize_zip_path("../escape").is_err());
        assert_eq!(normalize_zip_path("OEBPS\\ch01.xhtml")?, "OEBPS/ch01.xhtml");

        assert!(ZipArchive::open(b"tiny".to_vec(), EpubLimits::default()).is_err());
        assert!(ZipArchive::open(vec![0u8; 40], EpubLimits::default()).is_err());

        let epub = parse_epub(minimal_epub_bytes(), EpubLimits::default())?;
        assert_eq!(epub.metadata.title, "Back to Metal");
        assert_eq!(epub.sections.len(), 2);
        assert_eq!(epub.sections[0].id, CONTENTS_SECTION_ID);
        assert_eq!(epub.sections[0].kind, "contents");
        assert_eq!(epub.sections[1].id, "oebpsch01");
        assert!(!epub.sections[1].html.contains("<script"));
        assert!(!epub.sections[1].html.contains("javascript:"));
        assert!(epub.sections[1].html.contains("id=\"bk-intro\""));
        assert!(epub.sections[1].html.contains("href=\"#bk-intro\""));
        assert!(epub.sections[1]
            .html
            .contains("rel=\"noopener noreferrer\""));
        assert!(epub.sections[1].words >= 5);
        assert_eq!(epub.toc.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn book_store_caches_serves_etag_304_and_handles_unavailable(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let epub = minimal_epub_bytes();
        let ok_fetcher: BookArchiveFetcher = Arc::new(move |_url| {
            let data = epub.clone();
            Box::pin(async move { Ok(data) })
        });
        let store = BookStore::with_fetcher(ok_fetcher, EpubLimits::default(), 60_000, 60_000);

        // Unknown slug -> 404
        assert_eq!(
            store
                .handle_content_request("unknown-book", &HeaderMap::new())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );

        // First load -> 200 with ETag
        let resp = store
            .handle_content_request("back-to-metal", &HeaderMap::new())
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let etag = resp
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .ok_or("missing etag")?
            .to_string();

        // Conditional request -> 304 Not Modified
        let mut inm = HeaderMap::new();
        inm.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("W/{etag}"))?,
        );
        assert_eq!(
            store
                .handle_content_request("back-to-metal", &inm)
                .await
                .status(),
            StatusCode::NOT_MODIFIED
        );

        // Failing fetcher -> 503 with Retry-After + cached failure backoff
        let fail_fetcher: BookArchiveFetcher =
            Arc::new(|_url| Box::pin(async { Err(BookError::Unavailable("upstream 500".into())) }));
        let fail_store =
            BookStore::with_fetcher(fail_fetcher, EpubLimits::default(), 60_000, 60_000);
        let r503 = fail_store
            .handle_content_request("back-to-metal", &HeaderMap::new())
            .await;
        assert_eq!(r503.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            r503.headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("60")
        );
        // Backoff immediately returns 503 without calling fetcher again
        assert_eq!(
            fail_store
                .handle_content_request("back-to-metal", &HeaderMap::new())
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        // Stale copy stays in service when background refresh fails
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_c = calls.clone();
        let epub2 = minimal_epub_bytes();
        let flaky_fetcher: BookArchiveFetcher = Arc::new(move |_| {
            let n = calls_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let data = epub2.clone();
            Box::pin(async move {
                if n == 0 {
                    Ok(data)
                } else {
                    Err(BookError::Unavailable("refresh failed".into()))
                }
            })
        });
        let stale_store = BookStore::with_fetcher(flaky_fetcher, EpubLimits::default(), 0, 60_000);
        let _ = format!("{stale_store:?}");
        assert!(stale_store.get_book("back-to-metal").await?.is_some());
        assert!(stale_store.get_book("back-to-metal").await?.is_some());
        // Within retry backoff, stale copy is served immediately
        assert!(stale_store.get_book("back-to-metal").await?.is_some());

        // Exercise ZIP & EPUB security bounds
        let tiny_limits = EpubLimits {
            max_archive_bytes: 10,
            ..EpubLimits::default()
        };
        assert!(ZipArchive::open(minimal_epub_bytes(), tiny_limits).is_err());

        let entry_limits = EpubLimits {
            max_entries: 1,
            ..EpubLimits::default()
        };
        assert!(ZipArchive::open(minimal_epub_bytes(), entry_limits).is_err());

        let size_limits = EpubLimits {
            max_entry_bytes: 5,
            ..EpubLimits::default()
        };
        assert!(ZipArchive::open(minimal_epub_bytes(), size_limits).is_err());

        let section_limits = EpubLimits {
            max_sections: 1,
            ..EpubLimits::default()
        };
        assert!(parse_epub(minimal_epub_bytes(), section_limits).is_err());

        let html_limits = EpubLimits {
            max_section_html_bytes: 10,
            ..EpubLimits::default()
        };
        assert!(parse_epub(minimal_epub_bytes(), html_limits).is_err());

        // Corrupt CRC-32 inside ZIP triggers verification error
        let mut bad_crc = build_test_zip(&[("a.txt", b"hello", false)]);
        let pos = bad_crc
            .iter()
            .position(|&b| b == b'h')
            .ok_or("no stored 'hello'")?;
        bad_crc[pos] = b'X';
        let bad_zip = ZipArchive::open(bad_crc, EpubLimits::default())?;
        assert!(bad_zip.read_entry("a.txt").is_err());
        assert!(bad_zip.read_entry("missing.txt").is_err());

        // Production HTTP BookStore against local mock EPUB server (200 OK, 404, oversized, chunked oversized, transport error)
        let http_store = BookStore::new_http();
        let _ = format!("{http_store:?}");

        let mock_app = axum::Router::new()
            .route(
                "/ok.epub",
                axum::routing::get(|| async { (StatusCode::OK, minimal_epub_bytes()) }),
            )
            .route(
                "/missing.epub",
                axum::routing::get(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                "/big.epub",
                axum::routing::get(|| async { (StatusCode::OK, vec![b'X'; 64]) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx_srv, rx_srv) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app)
                .with_graceful_shutdown(async move {
                    let _ = rx_srv.await;
                })
                .await;
        });

        // Raw chunked server (no Content-Length header) to exercise post-download byte cap
        let chunk_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let chunk_addr = chunk_listener.local_addr()?;
        let chunk_srv = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = chunk_listener.accept().await?;
            let mut buf = [0u8; 512];
            let request_len = sock.read(&mut buf).await?;
            assert!(request_len > 0);
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n14\r\n12345678901234567890\r\n0\r\n\r\n",
            )
            .await
        });

        let fetcher = http_epub_fetcher(1024 * 1024);
        let downloaded = fetcher(format!("http://{addr}/ok.epub")).await?;
        assert!(!downloaded.is_empty());
        assert!(fetcher(format!("http://{addr}/missing.epub"))
            .await
            .is_err());

        let small_fetcher = http_epub_fetcher(16);
        assert!(small_fetcher(format!("http://{addr}/big.epub"))
            .await
            .is_err());
        assert!(
            small_fetcher(format!("http://{chunk_addr}/stream-big.epub"))
                .await
                .is_err()
        );
        assert!(small_fetcher("http://127.0.0.1:1/unreachable.epub".into())
            .await
            .is_err());
        let _ = tx_srv.send(());
        joined(srv).await?;
        joined(chunk_srv).await??;

        // Unknown book slug returns None
        assert!(http_store
            .get_book("nonexistent-book-slug")
            .await?
            .is_none());

        // Additional XML/HTML/ZIP/EPUB edge cases
        assert_eq!(
            extract_xml_attr("<x xa=\"1\" a=unquoted a=\"unterminated", "a"),
            None
        );
        assert_eq!(
            extract_xml_attr("a=\"direct\"", "a").as_deref(),
            Some("direct")
        );
        assert_eq!(
            extract_first_tag_text("<title>   </title><title>unclosed", &["title"]),
            None
        );
        let (unclosed_body, _) = sanitize_book_html("<body unclosed");
        assert!(unclosed_body.is_empty());
        let (unclosed_tag, _) = sanitize_book_html("<p>hi</p><unclosed");
        assert_eq!(unclosed_tag, "<p>hi</p>");
        let (edge_html, _) = sanitize_book_html(
            "<body><p id=\"!!!\"><a href=\"#!!!\">x</a><a href=\"javascript:alert(1)\">y</a><script>bad</script><style>x",
        );
        assert!(!edge_html.contains("javascript:"));
        // Cached failure backoff hits early error path on 2nd call
        let fail_fetcher: BookArchiveFetcher =
            Arc::new(|_| Box::pin(async { Err(BookError::Unavailable("offline".into())) }));
        let fail_store =
            BookStore::with_fetcher(fail_fetcher, EpubLimits::default(), 60_000, 60_000);
        assert!(fail_store.get_book("back-to-metal").await.is_err());
        assert!(fail_store.get_book("back-to-metal").await.is_err());
        // Unclosed <item and <itemref tags at EOF in OPF
        let unclosed_opf = build_test_zip(&[
            (
                "META-INF/container.xml",
                br#"<container><rootfiles><rootfile full-path="OEBPS/c.opf"/></rootfiles></container>"#,
                false,
            ),
            ("OEBPS/c.opf", br#"<package><manifest><item unclosed"#, false),
        ]);
        assert!(parse_epub(unclosed_opf, EpubLimits::default()).is_err());
        let unclosed_spine = build_test_zip(&[
            (
                "META-INF/container.xml",
                br#"<container><rootfiles><rootfile full-path="OEBPS/c.opf"/></rootfiles></container>"#,
                false,
            ),
            (
                "OEBPS/c.opf",
                br#"<package><manifest></manifest><spine><itemref unclosed"#,
                false,
            ),
        ]);
        assert!(parse_epub(unclosed_spine, EpubLimits::default()).is_err());
        // Directory entry in ZIP, truncated central-dir name, truncated local data
        let with_dir = build_test_zip(&[("OEBPS/", b"", false), ("OEBPS/a.txt", b"ok", false)]);
        let dir_zip = ZipArchive::open(with_dir, EpubLimits::default())?;
        assert_eq!(dir_zip.read_text("OEBPS/a.txt")?, "ok");
        let mut trunc_name = build_test_zip(&[("a.txt", b"ok", false)]);
        let cd_off_t = u32::from_le_bytes([
            trunc_name[trunc_name.len() - 6],
            trunc_name[trunc_name.len() - 5],
            trunc_name[trunc_name.len() - 4],
            trunc_name[trunc_name.len() - 3],
        ]) as usize;
        trunc_name[cd_off_t + 28..cd_off_t + 30].copy_from_slice(&5000u16.to_le_bytes());
        assert!(ZipArchive::open(trunc_name, EpubLimits::default()).is_err());
        let mut trunc_data = build_test_zip(&[("a.txt", b"ok", false)]);
        let cd_off_d = u32::from_le_bytes([
            trunc_data[trunc_data.len() - 6],
            trunc_data[trunc_data.len() - 5],
            trunc_data[trunc_data.len() - 4],
            trunc_data[trunc_data.len() - 3],
        ]) as usize;
        trunc_data[cd_off_d + 20..cd_off_d + 24].copy_from_slice(&5000u32.to_le_bytes());
        let trunc_data_zip = ZipArchive::open(trunc_data, EpubLimits::default())?;
        assert!(trunc_data_zip.read_entry("a.txt").is_err());
        // EPUB with malformed OPF manifest/spine tags (path traversal href, missing idref, unclosed tags)
        let weird_opf = build_test_zip(&[
            (
                "META-INF/container.xml",
                br#"<container><rootfiles><rootfile full-path="OEBPS/c.opf"/></rootfiles></container>"#,
                false,
            ),
            (
                "OEBPS/c.opf",
                br#"<package><manifest><item id="bad" href="../../escape.xhtml" media-type="application/xhtml+xml"/><item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/><item unclosed</manifest><spine><itemref other="x"/><itemref idref="ch"/><itemref unclosed</spine></package>"#,
                false,
            ),
            ("OEBPS/ch.xhtml", b"<html><body><h1>Title</h1></body></html>", false),
        ]);
        assert!(parse_epub(weird_opf, EpubLimits::default()).is_ok());

        // Sanitizer strips <style>, <iframe>, <svg>, preserves <br/>, <hr/>, ignores comments
        let (clean, words) = sanitize_book_html(
            "<!-- comment --><style>body{}</style><svg><path/></svg><p>Alpha<br/>Beta<hr/></p><unknown>Gamma</unknown>",
        );
        assert!(!clean.contains("style"));
        assert!(!clean.contains("svg"));
        assert!(clean.contains("<br/>"));
        assert!(clean.contains("<hr/>"));
        assert_eq!(words, 3);

        // Cover remaining ZIP/EPUB/XML helper edge cases
        assert_eq!(
            normalize_zip_path("./OEBPS//ch01.xhtml")?,
            "OEBPS/ch01.xhtml"
        );
        assert!(read_u16_le(&[1], 0).is_err());
        assert!(read_u32_le(&[1, 2], 0).is_err());
        assert_eq!(
            extract_xml_attr("<x a='single'/>", "a").as_deref(),
            Some("single")
        );
        assert_eq!(derive_section_id("!!!.xhtml"), "section");
        assert_eq!(derive_section_id("ch01"), "ch01");
        assert_eq!(
            sanitize_book_html("<p>no body tag</p>").0,
            "<p>no body tag</p>"
        );
        assert_eq!(strip_all_tags("<b>hi</b>"), "hi");

        // Central directory out of bounds
        let mut oob_cd = build_test_zip(&[("a.txt", b"ok", false)]);
        let eocd_pos = oob_cd.len() - 22;
        oob_cd[eocd_pos + 16..eocd_pos + 20].copy_from_slice(&999_999u32.to_le_bytes());
        assert!(ZipArchive::open(oob_cd, EpubLimits::default()).is_err());

        // Corrupt central directory signature
        let mut bad_cd = build_test_zip(&[("a.txt", b"ok", false)]);
        let cd_off_pos = bad_cd.len() - 6;
        let cd_off = u32::from_le_bytes([
            bad_cd[cd_off_pos],
            bad_cd[cd_off_pos + 1],
            bad_cd[cd_off_pos + 2],
            bad_cd[cd_off_pos + 3],
        ]) as usize;
        bad_cd[cd_off] = 0x00;
        assert!(ZipArchive::open(bad_cd, EpubLimits::default()).is_err());

        // Corrupt local file header signature
        let mut bad_lfh = build_test_zip(&[("a.txt", b"ok", false)]);
        bad_lfh[0] = 0x00;
        let bad_lfh_zip = ZipArchive::open(bad_lfh, EpubLimits::default())?;
        assert!(bad_lfh_zip.read_entry("a.txt").is_err());

        // Unsupported compression method (method = 99)
        let mut bad_method = build_test_zip(&[("a.txt", b"ok", false)]);
        let cd_off2 = u32::from_le_bytes([
            bad_method[bad_method.len() - 6],
            bad_method[bad_method.len() - 5],
            bad_method[bad_method.len() - 4],
            bad_method[bad_method.len() - 3],
        ]) as usize;
        bad_method[cd_off2 + 10..cd_off2 + 12].copy_from_slice(&99u16.to_le_bytes());
        let bad_method_zip = ZipArchive::open(bad_method, EpubLimits::default())?;
        assert!(bad_method_zip.read_entry("a.txt").is_err());

        // Deflate bomb exceeding max_entry_bytes (declared uncompressed_size = 5, actual = 200)
        let mut bomb = build_test_zip(&[("bomb.txt", &[b'A'; 200], true)]);
        let cd_off3 = u32::from_le_bytes([
            bomb[bomb.len() - 6],
            bomb[bomb.len() - 5],
            bomb[bomb.len() - 4],
            bomb[bomb.len() - 3],
        ]) as usize;
        bomb[cd_off3 + 24..cd_off3 + 28].copy_from_slice(&5u32.to_le_bytes());
        let bomb_limits = EpubLimits {
            max_entry_bytes: 20,
            ..EpubLimits::default()
        };
        let bomb_zip = ZipArchive::open(bomb, bomb_limits)?;
        assert!(bomb_zip.read_entry("bomb.txt").is_err());

        // Corrupt deflate payload -> inflate error
        let mut bad_deflate = build_test_zip(&[("d.txt", b"hello deflate world", true)]);
        // flip bytes in local payload right after 30 + 5 = 35
        bad_deflate[35] ^= 0xff;
        bad_deflate[36] ^= 0xff;
        let bad_def_zip = ZipArchive::open(bad_deflate, EpubLimits::default())?;
        assert!(bad_def_zip.read_entry("d.txt").is_err());

        // EPUB missing rootfile full-path
        let no_root = build_test_zip(&[("META-INF/container.xml", b"<container/>", false)]);
        assert!(parse_epub(no_root, EpubLimits::default()).is_err());

        // EPUB with empty spine
        let empty_spine = build_test_zip(&[
            (
                "META-INF/container.xml",
                br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#,
                false,
            ),
            ("c.opf", br#"<package><manifest/><spine/></package>"#, false),
        ]);
        assert!(parse_epub(empty_spine, EpubLimits::default()).is_err());

        // EPUB with non-HTML item, missing manifest itemref, and full metadata fallback/override
        let rich_epub = build_test_zip(&[
            (
                "META-INF/container.xml",
                br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#,
                false,
            ),
            (
                "c.opf",
                br#"<package><metadata><dc:description>Custom Desc</dc:description><dc:publisher>Custom Pub</dc:publisher><dc:language>fr</dc:language></metadata><manifest><item id="img" href="a.png" media-type="image/png"/><item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="missing"/><itemref idref="img"/><itemref idref="ch"/></spine></package>"#,
                false,
            ),
            ("ch.xhtml", b"<html><body><p>Body without heading</p></body></html>", false),
        ]);
        let parsed_rich = parse_epub(rich_epub, EpubLimits::default())?;
        assert_eq!(parsed_rich.sections.len(), 1);
        assert_eq!(parsed_rich.sections[0].title, "ch");
        let book_def = home_catalog()
            .book_by_slug("back-to-metal")
            .ok_or("back-to-metal is not in the catalog")?;
        let payload = build_book_payload(book_def, parsed_rich);
        assert_eq!(payload.title, book_def.title);
        assert_eq!(payload.author, book_def.author);
        assert_eq!(payload.subtitle, "Custom Desc");
        assert_eq!(payload.publisher, "Custom Pub");
        assert_eq!(payload.language, "fr");
        Ok(())
    }

    #[test]
    fn sanitizer_keeps_text_after_a_self_closing_script_and_drops_anchor_names() {
        let (html, _) = sanitize_book_html(r#"<body><p>a<script/>b <a name="n">c</a></p></body>"#);
        assert_eq!(html, "<p>ab <a>c</a></p>");
    }

    #[test]
    fn attribute_lookup_skips_longer_names_and_tag_text_needs_a_closed_start_tag() {
        assert_eq!(
            extract_xml_attr(r#"link hreflang="en" href="ch2.xhtml""#, "href").as_deref(),
            Some("ch2.xhtml")
        );
        assert_eq!(extract_first_tag_text("<dc:title", &["dc:title"]), None);
    }

    #[tokio::test]
    async fn a_failed_book_load_is_retried_once_the_backoff_has_passed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let epub = minimal_epub_bytes();
        let fetcher: BookArchiveFetcher = Arc::new(move |_| {
            let first = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let data = epub.clone();
            Box::pin(async move {
                if first {
                    Err(BookError::Unavailable("upstream 500".into()))
                } else {
                    Ok(data)
                }
            })
        });
        let store = BookStore::with_fetcher(fetcher, EpubLimits::default(), 60_000, 0);

        assert!(matches!(
            store.get_book("back-to-metal").await,
            Err(BookError::Unavailable(_))
        ));
        let book = store
            .get_book("back-to-metal")
            .await?
            .ok_or("no book after the retry")?;

        assert_eq!(book.payload.title, "Back to Metal");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        Ok(())
    }
}
