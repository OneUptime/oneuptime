//! Bounded pure-Rust ZIP & EPUB 2/3 reader (its sections sanitized by `book_html.rs`), and
//! the stale-while-revalidate `BookStore` powering `/books/:slug/content.json`
//! (`packages/Home/Utils/Books/*`, `#13771`).

use crate::book_html::{book_anchor_id, sanitize_book_html, HtmlOptions, InternalLink};
use crate::book_markup::{normalize_whitespace, Document, Element};
use crate::catalog::{home_catalog, BookDefinition, BookLicense};
use crate::js;
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use flate2::read::DeflateDecoder;
use ou_http_kit::{GuardedClient, ProxyConfig, SsrfPolicy};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use url::Url;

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
    pub max_total_html_bytes: usize,
}

impl Default for EpubLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: 25 * 1024 * 1024,
            max_entries: 2000,
            max_entry_bytes: 4 * 1024 * 1024,
            max_sections: 400,
            max_section_html_bytes: 1024 * 1024,
            max_total_html_bytes: 16 * 1024 * 1024,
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
// Bounded ZIP Reader (`Utils/Books/Zip.ts`)
// ============================================================================

const END_OF_CENTRAL_DIRECTORY_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const CENTRAL_DIRECTORY_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LOCAL_FILE_HEADER_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const END_OF_CENTRAL_DIRECTORY_SIZE: usize = 22;
const CENTRAL_DIRECTORY_HEADER_SIZE: usize = 46;
const LOCAL_FILE_HEADER_SIZE: usize = 30;
const FLAG_ENCRYPTED: u16 = 0x1;

#[derive(Debug, Clone)]
struct ZipEntryMeta {
    flags: u16,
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

/// A ZIP path with `\` read as `/` and its empty and `.` segments dropped, each `..` taking
/// away the segment before it: `None` when a `..` has none to take.
pub fn normalize_zip_path(path: &str) -> Option<String> {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            _ => segments.push(segment),
        }
    }
    Some(segments.join("/"))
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

fn zip_error(message: impl Into<String>) -> BookError {
    BookError::Zip(message.into())
}

impl ZipArchive {
    /// Reads the archive's central directory within `limits`.
    pub fn open(bytes: Vec<u8>, limits: EpubLimits) -> Result<Self, BookError> {
        if bytes.len() > limits.max_archive_bytes {
            return Err(zip_error(format!(
                "Archive is {} bytes, above the {} byte limit.",
                bytes.len(),
                limits.max_archive_bytes
            )));
        }
        if bytes.len() < END_OF_CENTRAL_DIRECTORY_SIZE {
            return Err(zip_error("Not a ZIP archive: too short."));
        }
        // The end of the central directory, searched for back over a comment of any length.
        let last = bytes.len() - END_OF_CENTRAL_DIRECTORY_SIZE;
        let end = (last.saturating_sub(0xffff)..=last)
            .rev()
            .find(|&at| bytes[at..at + 4] == END_OF_CENTRAL_DIRECTORY_SIGNATURE)
            .ok_or_else(|| zip_error("Not a ZIP archive: no end of central directory."))?;
        let disk_number = read_u16_le(&bytes, end + 4)?;
        let entry_count = read_u16_le(&bytes, end + 10)?;
        let directory_size = read_u32_le(&bytes, end + 12)? as usize;
        let directory_offset = read_u32_le(&bytes, end + 16)?;
        if disk_number != 0 {
            return Err(zip_error("Multi-disk ZIP archives are not supported."));
        }
        if entry_count == 0xffff || directory_offset == 0xffff_ffff {
            return Err(zip_error("ZIP64 archives are not supported."));
        }
        let entry_count = usize::from(entry_count);
        if entry_count > limits.max_entries {
            return Err(zip_error(format!(
                "Archive has {entry_count} entries, above the {} entry limit.",
                limits.max_entries
            )));
        }
        let directory_offset = directory_offset as usize;
        if directory_offset + directory_size > end {
            return Err(zip_error("Central directory lies outside the archive."));
        }

        let mut entries = HashMap::with_capacity(entry_count);
        let mut offset = directory_offset;
        for _ in 0..entry_count {
            if offset + CENTRAL_DIRECTORY_HEADER_SIZE > end {
                return Err(zip_error("Central directory is truncated."));
            }
            if bytes[offset..offset + 4] != CENTRAL_DIRECTORY_SIGNATURE {
                return Err(zip_error("Central directory entry has a bad signature."));
            }
            let name_length = usize::from(read_u16_le(&bytes, offset + 28)?);
            let name_start = offset + CENTRAL_DIRECTORY_HEADER_SIZE;
            let next_offset = name_start
                + name_length
                + usize::from(read_u16_le(&bytes, offset + 30)?)
                + usize::from(read_u16_le(&bytes, offset + 32)?);
            if next_offset > end {
                return Err(zip_error("Central directory entry is truncated."));
            }
            let raw_name = String::from_utf8_lossy(&bytes[name_start..name_start + name_length]);
            // A directory, or a name no path can be made of, is no entry; the first of a
            // name is the one read.
            if let Some(name) = normalize_zip_path(&raw_name)
                .filter(|name| !name.is_empty() && !raw_name.ends_with('/'))
            {
                let meta = ZipEntryMeta {
                    flags: read_u16_le(&bytes, offset + 8)?,
                    method: read_u16_le(&bytes, offset + 10)?,
                    crc32: read_u32_le(&bytes, offset + 16)?,
                    compressed_size: read_u32_le(&bytes, offset + 20)? as usize,
                    uncompressed_size: read_u32_le(&bytes, offset + 24)? as usize,
                    local_header_offset: read_u32_le(&bytes, offset + 42)? as usize,
                };
                entries.entry(name).or_insert(meta);
            }
            offset = next_offset;
        }

        Ok(Self {
            data: bytes,
            entries,
            max_entry_bytes: limits.max_entry_bytes,
        })
    }

    /// The entry at `name`, inflated and checked; `None` when the archive has none there.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, BookError> {
        let Some((name, entry)) = normalize_zip_path(name)
            .and_then(|name| self.entries.get(&name).map(|entry| (name, entry)))
        else {
            return Ok(None);
        };
        if entry.flags & FLAG_ENCRYPTED != 0 {
            return Err(zip_error(format!("Entry \"{name}\" is encrypted.")));
        }
        if entry.uncompressed_size > self.max_entry_bytes {
            return Err(zip_error(format!(
                "Entry \"{name}\" is {} bytes, above the {} byte limit.",
                entry.uncompressed_size, self.max_entry_bytes
            )));
        }
        let header = entry.local_header_offset;
        if header + LOCAL_FILE_HEADER_SIZE > self.data.len() {
            return Err(zip_error(format!("Entry \"{name}\" has no local header.")));
        }
        if self.data[header..header + 4] != LOCAL_FILE_HEADER_SIGNATURE {
            return Err(zip_error(format!(
                "Entry \"{name}\" has a bad local header."
            )));
        }
        let data_start = header
            + LOCAL_FILE_HEADER_SIZE
            + usize::from(read_u16_le(&self.data, header + 26)?)
            + usize::from(read_u16_le(&self.data, header + 28)?);
        let compressed = self
            .data
            .get(data_start..data_start + entry.compressed_size)
            .ok_or_else(|| zip_error(format!("Entry \"{name}\" is truncated.")))?;

        let data = match entry.method {
            0 => compressed.to_vec(),
            8 => {
                // One byte of headroom lets an understated size be seen below; more than
                // that is not inflated at all.
                let mut data = Vec::with_capacity(entry.uncompressed_size);
                let inflated = DeflateDecoder::new(compressed)
                    .take(entry.uncompressed_size as u64 + 2)
                    .read_to_end(&mut data);
                if inflated.is_err() || data.len() > entry.uncompressed_size + 1 {
                    return Err(zip_error(format!(
                        "Entry \"{name}\" could not be inflated."
                    )));
                }
                data
            }
            other => {
                return Err(zip_error(format!(
                    "Entry \"{name}\" uses unsupported compression method {other}."
                )));
            }
        };
        if data.len() != entry.uncompressed_size {
            return Err(zip_error(format!("Entry \"{name}\" has the wrong size.")));
        }
        if crc32fast::hash(&data) != entry.crc32 {
            return Err(zip_error(format!(
                "Entry \"{name}\" failed its CRC-32 check."
            )));
        }
        Ok(Some(data))
    }

    /// The entry at `name` as UTF-8 text, without a leading byte order mark.
    pub fn read_text(&self, name: &str) -> Result<Option<String>, BookError> {
        Ok(self.read(name)?.map(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
        }))
    }
}

// ============================================================================
// EPUB 2/3 Reader (`Utils/Books/Epub.ts`)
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

/// The media types of the documents the reader shows.
const XHTML_MEDIA_TYPES: &[&str] = &["application/xhtml+xml", "text/html"];

/// How deep a table of contents is read. Node's reader recursed without a bound, so a book
/// nested deeper than this would only have run it out of stack.
const MAX_TOC_DEPTH: usize = 32;

fn epub_error(message: impl Into<String>) -> BookError {
    BookError::Epub(message.into())
}

/// A document the package lists.
#[derive(Debug)]
struct ManifestItem {
    id: String,
    path: String,
    media_type: String,
    properties: Vec<String>,
}

/// An entry of the book's own table of contents, before it is checked against the book.
#[derive(Debug)]
struct RawTocEntry {
    label: String,
    href: String,
    children: Vec<RawTocEntry>,
}

/// A link's document and its fragment.
fn split_href(href: &str) -> (&str, &str) {
    href.split_once('#').unwrap_or((href, ""))
}

/// JavaScript's `decodeURIComponent`: `None` where it throws.
fn decode_uri_component(value: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let hex = after
                .get(..2)
                .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))?;
            decoded.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = &after[2..];
        } else {
            decoded.push(byte);
            rest = after;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The text decoded as a URI component, or as it is when it is no such thing.
fn safe_decode_uri(value: &str) -> String {
    decode_uri_component(value).unwrap_or_else(|| value.to_string())
}

/// A normalized archive path's directory, `.` for one at the top.
fn posix_dirname(path: &str) -> &str {
    path.rsplit_once('/')
        .map_or(".", |(directory, _)| directory)
}

/// `href` resolved against the document at `base_path`, both archive paths.
fn resolve_archive_path(base_path: &str, href: &str) -> Option<String> {
    let file = safe_decode_uri(split_href(href).0.split('?').next().unwrap_or_default());
    if file.is_empty() {
        return normalize_zip_path(base_path);
    }
    let directory = posix_dirname(base_path);
    if file.starts_with('/') || directory == "." {
        return normalize_zip_path(&file);
    }
    normalize_zip_path(&format!("{directory}/{file}"))
}

/// `path.posix.relative` between two normalized archive paths.
fn relative_path(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.split('/').collect();
    let to: Vec<&str> = to.split('/').collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    parts.join("/")
}

/// A section's stable, URL-safe id, from its document's path relative to the package:
/// `m/01.xhtml` is `m01`, `why.xhtml` is `why`.
pub fn section_id_for_path(relative_path: &str) -> String {
    // `/\.[^./]+$/`: the extension, if the last dot starts one.
    let without_extension = match relative_path.rsplit_once('.') {
        Some((stem, extension)) if !extension.is_empty() && !extension.contains('/') => stem,
        _ => relative_path,
    };
    let mut id = String::new();
    for c in without_extension.to_lowercase().replace('/', "").chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            id.push(c);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id = id.trim_matches('-');
    let id = &id[..id.len().min(48)];
    if id.is_empty() {
        "section".to_string()
    } else {
        id.to_string()
    }
}

/// A top-level entry with whole sections under it ("Stage 1 · Decide" over Moves 01-04);
/// one whose children are only anchors into its own section is no part.
fn is_part_entry(entry: &BookTocEntry) -> bool {
    entry.children.iter().any(|child| child.anchor_id.is_none())
}

fn count_words(html: &str) -> usize {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    // `/<[^>]*>/g`: a `<` with no `>` after it is text (none in a sanitized section).
    while let Some((before, (_, after))) = rest
        .split_once('<')
        .and_then(|(before, tag)| Some((before, tag.split_once('>')?)))
    {
        text.push_str(before);
        text.push(' ');
        rest = after;
    }
    text.push_str(rest);
    text.split(js::is_space)
        .filter(|word| !word.is_empty())
        .count()
}

/// The whitespace-normalized text of the first element named `name`, as a local or a
/// qualified name; empty when there is none.
fn first_text(root: Element<'_>, name: &str) -> String {
    root.find_first(|element| element.qualified_name() == name || element.name() == name)
        .map(|element| normalize_whitespace(&element.text_content()))
        .unwrap_or_default()
}

fn read_metadata(opf: Element<'_>) -> BookMetadata {
    let modified = opf.find_first(|element| {
        element.name() == "meta" && element.attributes().get("property") == Some("dcterms:modified")
    });
    BookMetadata {
        title: first_text(opf, "dc:title"),
        creator: first_text(opf, "dc:creator"),
        publisher: first_text(opf, "dc:publisher"),
        language: first_text(opf, "dc:language"),
        description: first_text(opf, "dc:description"),
        identifier: first_text(opf, "dc:identifier"),
        modified: modified
            .map(|element| normalize_whitespace(&element.text_content()))
            .unwrap_or_default(),
    }
}

/// An EPUB 3 navigation document's list, `depth` lists deep.
fn read_nav_list(list: Element<'_>, depth: usize) -> Vec<RawTocEntry> {
    list.child_elements("li")
        .map(|item| {
            let link = item
                .child_elements("a")
                .next()
                .or_else(|| item.child_elements("span").next());
            let nested = item
                .child_elements("ol")
                .next()
                .filter(|_| depth < MAX_TOC_DEPTH);
            RawTocEntry {
                label: link
                    .map(|link| normalize_whitespace(&link.text_content()))
                    .unwrap_or_default(),
                href: link
                    .and_then(|link| link.attributes().non_empty("href"))
                    .unwrap_or_default()
                    .to_string(),
                children: nested
                    .map(|nested| read_nav_list(nested, depth + 1))
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// The table of contents of an EPUB 3 navigation document: its `toc` nav, or else its first.
fn read_nav_document(nav: Element<'_>) -> Vec<RawTocEntry> {
    nav.find_first(|element| {
        element.name() == "nav"
            && element
                .attributes()
                .get("epub:type")
                .unwrap_or_default()
                .split(js::is_space)
                .any(|kind| kind == "toc")
    })
    .or_else(|| nav.find_first(|element| element.name() == "nav"))
    .and_then(|toc| toc.child_elements("ol").next())
    .map(|list| read_nav_list(list, 0))
    .unwrap_or_default()
}

/// An EPUB 2 NCX's navigation points under `parent`, `depth` points deep.
fn read_ncx_points(parent: Element<'_>, depth: usize) -> Vec<RawTocEntry> {
    parent
        .child_elements("navpoint")
        .map(|point| RawTocEntry {
            label: point
                .child_elements("navlabel")
                .next()
                .map(|label| normalize_whitespace(&label.text_content()))
                .unwrap_or_default(),
            href: point
                .child_elements("content")
                .next()
                .and_then(|content| content.attributes().non_empty("src"))
                .unwrap_or_default()
                .to_string(),
            children: if depth < MAX_TOC_DEPTH {
                read_ncx_points(point, depth + 1)
            } else {
                Vec::new()
            },
        })
        .collect()
}

fn read_ncx_document(ncx: Element<'_>) -> Vec<RawTocEntry> {
    ncx.find_first(|element| element.name() == "navmap")
        .map(|nav_map| read_ncx_points(nav_map, 0))
        .unwrap_or_default()
}

/// The entries that have a label and lead somewhere in the book, each to its own section
/// or, without one, to its first child's.
fn to_toc_entries(
    entries: &[RawTocEntry],
    link_to: &dyn Fn(&str) -> Option<(String, String)>,
) -> Vec<BookTocEntry> {
    let mut result = Vec::new();
    for entry in entries {
        let target = Some(entry.href.as_str())
            .filter(|href| !href.is_empty())
            .and_then(link_to);
        let children = to_toc_entries(&entry.children, link_to);
        if entry.label.is_empty() || (target.is_none() && children.is_empty()) {
            continue;
        }
        let (section_id, anchor_id) = match target {
            Some((section_id, fragment)) => {
                let anchor_id = Some(fragment)
                    .filter(|fragment| !fragment.is_empty())
                    .and_then(|fragment| book_anchor_id(&section_id, &fragment));
                (section_id, anchor_id)
            }
            None => (
                children
                    .first()
                    .map(|child| child.section_id.clone())
                    .unwrap_or_default(),
                None,
            ),
        };
        result.push(BookTocEntry {
            label: entry.label.clone(),
            section_id,
            anchor_id,
            children,
        });
    }
    result
}

/// Each section's label: that of the last entry that points at the section itself, not at
/// an anchor inside it.
fn collect_labels(entries: &[BookTocEntry], labels: &mut HashMap<String, String>) {
    for entry in entries {
        if entry.anchor_id.is_none() {
            labels.insert(entry.section_id.clone(), entry.label.clone());
        }
        collect_labels(&entry.children, labels);
    }
}

/// A label's leading chapter number, `/^(\d{1,3})\s*[·.:–—-]\s*(.+)$/` read
/// on a label, whose white space is already normalized.
fn label_number(label: &str) -> Option<String> {
    let digits = label.bytes().take_while(u8::is_ascii_digit).count();
    let after = label[digits..]
        .trim_start_matches(js::is_space)
        .strip_prefix(['\u{b7}', '.', ':', '\u{2013}', '\u{2014}', '-'])?;
    ((1..=3).contains(&digits) && !after.is_empty()).then(|| label[..digits].to_string())
}

/// Reads an EPUB 3 (or EPUB 2) publication into the sections and table of contents the
/// in-page reader needs, as Node's `Utils/Books/Epub.ts` does; every section sanitized.
pub fn parse_epub(bytes: Vec<u8>, limits: EpubLimits) -> Result<ParsedEpub, BookError> {
    let archive = ZipArchive::open(bytes, limits)?;

    if let Some(mimetype) = archive.read_text("mimetype")? {
        if js::trim(&mimetype) != "application/epub+zip" {
            return Err(epub_error(format!(
                "Unexpected EPUB mimetype \"{}\".",
                js::trim(&mimetype)
            )));
        }
    }
    let container = archive
        .read_text("META-INF/container.xml")?
        .filter(|container| !container.is_empty())
        .ok_or_else(|| epub_error("The EPUB has no META-INF/container.xml."))?;
    let container = Document::parse(&container);
    let rootfiles = container
        .root()
        .find_elements(|element| element.name() == "rootfile");
    let package_path = rootfiles
        .iter()
        .find(|element| {
            element.attributes().get("media-type") == Some("application/oebps-package+xml")
        })
        .or_else(|| rootfiles.first())
        .and_then(|rootfile| rootfile.attributes().non_empty("full-path"))
        .and_then(normalize_zip_path)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| epub_error("The EPUB container names no package document."))?;
    let package_source = archive
        .read_text(&package_path)?
        .filter(|source| !source.is_empty())
        .ok_or_else(|| epub_error(format!("The package document {package_path} is missing.")))?;
    let package = Document::parse(&package_source);
    let opf = package.root();
    let package_directory = posix_dirname(&package_path);

    let mut manifest: Vec<ManifestItem> = Vec::new();
    let mut manifest_index: HashMap<String, usize> = HashMap::new();
    for item in opf.find_elements(|element| element.name() == "item") {
        let attributes = item.attributes();
        let id = attributes.non_empty("id");
        let path = attributes
            .non_empty("href")
            .and_then(|href| resolve_archive_path(&package_path, href))
            .filter(|path| !path.is_empty());
        if let (Some(id), Some(path)) = (id, path) {
            if !manifest_index.contains_key(id) {
                manifest_index.insert(id.to_string(), manifest.len());
                manifest.push(ManifestItem {
                    id: id.to_string(),
                    path,
                    media_type: attributes
                        .get("media-type")
                        .unwrap_or_default()
                        .to_lowercase(),
                    properties: attributes
                        .get("properties")
                        .unwrap_or_default()
                        .split(js::is_space)
                        .filter(|property| !property.is_empty())
                        .map(str::to_string)
                        .collect(),
                });
            }
        }
    }
    let manifest_item = |id: &str| manifest_index.get(id).map(|&index| &manifest[index]);

    let spine = opf
        .find_first(|element| element.name() == "spine")
        .ok_or_else(|| epub_error("The package document has no spine."))?;
    let nav_item = manifest
        .iter()
        .find(|item| item.properties.iter().any(|property| property == "nav"));
    let ncx_item = spine
        .attributes()
        .non_empty("toc")
        .and_then(manifest_item)
        .or_else(|| {
            manifest
                .iter()
                .find(|item| item.media_type == "application/x-dtbncx+xml")
        });
    let is_nav = |item: &ManifestItem| nav_item.is_some_and(|nav| nav.id == item.id);

    // Every spine document gets its id before any is sanitized, so links can resolve.
    // "contents" is the navigation document's, so a chapter that happens to be called
    // contents.xhtml becomes "contents-2" rather than be taken for it.
    let mut spine_items: Vec<&ManifestItem> = Vec::new();
    let mut section_id_by_path: HashMap<String, String> = HashMap::new();
    let mut used_ids: HashSet<String> = HashSet::from([CONTENTS_SECTION_ID.to_string()]);
    for itemref in spine.child_elements("itemref") {
        let Some(item) = manifest_item(itemref.attributes().get("idref").unwrap_or_default())
            .filter(|item| {
                XHTML_MEDIA_TYPES.contains(&item.media_type.as_str())
                    && !section_id_by_path.contains_key(&item.path)
            })
        else {
            continue;
        };
        if spine_items.len() >= limits.max_sections {
            return Err(epub_error(format!(
                "The EPUB has more than {} sections.",
                limits.max_sections
            )));
        }
        let mut id = if is_nav(item) {
            CONTENTS_SECTION_ID.to_string()
        } else if package_directory == "." {
            section_id_for_path(&item.path)
        } else {
            section_id_for_path(&relative_path(package_directory, &item.path))
        };
        if !is_nav(item) && used_ids.contains(&id) {
            let suffix = (2..)
                .find(|suffix| !used_ids.contains(&format!("{id}-{suffix}")))
                .unwrap_or_default();
            id = format!("{id}-{suffix}");
        }
        used_ids.insert(id.clone());
        section_id_by_path.insert(item.path.clone(), id);
        spine_items.push(item);
    }
    if spine_items.is_empty() {
        return Err(epub_error("The EPUB spine has no readable documents."));
    }

    // The section a link from the document at `base_path` leads to, and its fragment.
    let link_to = |base_path: &str, href: &str| {
        let section_id = section_id_by_path.get(&resolve_archive_path(base_path, href)?)?;
        Some((section_id.clone(), safe_decode_uri(split_href(href).1)))
    };

    // The table of contents: the EPUB 3 navigation document, or else the EPUB 2 NCX.
    let mut raw_toc = Vec::new();
    let mut toc_base_path = package_path.as_str();
    if let Some(nav) = nav_item {
        if let Some(source) = archive
            .read_text(&nav.path)?
            .filter(|source| !source.is_empty())
        {
            raw_toc = read_nav_document(Document::parse(&source).root());
            toc_base_path = &nav.path;
        }
    }
    if let Some(ncx) = ncx_item.filter(|_| raw_toc.is_empty()) {
        if let Some(source) = archive
            .read_text(&ncx.path)?
            .filter(|source| !source.is_empty())
        {
            raw_toc = read_ncx_document(Document::parse(&source).root());
            toc_base_path = &ncx.path;
        }
    }
    let toc = to_toc_entries(&raw_toc, &|href| link_to(toc_base_path, href));

    let mut label_by_section = HashMap::new();
    collect_labels(&toc, &mut label_by_section);
    let mut part_by_section = HashMap::new();
    for entry in toc.iter().filter(|entry| is_part_entry(entry)) {
        for child in entry
            .children
            .iter()
            .filter(|child| child.anchor_id.is_none())
        {
            part_by_section.insert(child.section_id.clone(), entry.label.clone());
        }
    }

    let mut sections = Vec::with_capacity(spine_items.len());
    let mut total_html_bytes: usize = 0;
    for item in spine_items {
        let id = section_id_by_path
            .get(&item.path)
            .cloned()
            .unwrap_or_default();
        if is_nav(item) {
            sections.push(BookSection {
                id,
                kind: "contents".to_string(),
                title: "Contents".to_string(),
                label: "Contents".to_string(),
                number: None,
                part: None,
                html: String::new(),
                words: 0,
            });
            continue;
        }
        let source = archive.read_text(&item.path)?.unwrap_or_default();
        let document = Document::parse(&source);
        let title = ["title", "h1", "h2"]
            .iter()
            .map(|name| first_text(document.root(), name))
            .find(|title| !title.is_empty())
            .unwrap_or_else(|| id.clone());
        let resolve = |href: &str| {
            link_to(&item.path, href).map(|(section_id, fragment)| InternalLink {
                section_id,
                fragment: Some(fragment).filter(|fragment| !fragment.is_empty()),
            })
        };
        let html = sanitize_book_html(
            &source,
            &HtmlOptions {
                section_id: &id,
                resolve_relative_link: &resolve,
            },
        );
        if html.len() > limits.max_section_html_bytes {
            return Err(epub_error(format!("Section {id} is too large.")));
        }
        total_html_bytes = total_html_bytes.saturating_add(html.len());
        if total_html_bytes > limits.max_total_html_bytes {
            return Err(epub_error(format!(
                "The EPUB exceeds the {} byte total HTML limit.",
                limits.max_total_html_bytes
            )));
        }
        let label = label_by_section
            .get(&id)
            .cloned()
            .unwrap_or_else(|| title.clone());
        sections.push(BookSection {
            number: label_number(&label),
            part: part_by_section.get(&id).cloned(),
            words: count_words(&html),
            kind: "text".to_string(),
            id,
            title,
            label,
            html,
        });
    }

    Ok(ParsedEpub {
        metadata: read_metadata(opf),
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

type InflightResult = Result<LoadedBook, String>;

#[derive(Debug, Default)]
struct BookCacheEntry {
    loaded: Option<LoadedBook>,
    /// When the last load failed and why, until a load succeeds.
    last_failure: Option<(u64, String)>,
    /// Single in-flight download/parse shared by concurrent readers for this slug.
    inflight: Option<watch::Receiver<Option<InflightResult>>>,
}

struct BookStoreInner {
    fetcher: BookArchiveFetcher,
    limits: EpubLimits,
    fresh_for_ms: u64,
    retry_after_failure_ms: u64,
    cache: Mutex<HashMap<String, BookCacheEntry>>,
}

/// In-memory SWR cache for parsed books.
pub struct BookStore {
    inner: Arc<BookStoreInner>,
}

impl std::fmt::Debug for BookStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BookStore")
            .field("fresh_for_ms", &self.inner.fresh_for_ms)
            .finish()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn map_book_err<E: std::fmt::Display>(err: E) -> BookError {
    BookError::Unavailable(err.to_string())
}

/// Builds an SSRF-guarded, redirect-refusing, bounded HTTP EPUB fetcher using `policy`.
fn http_epub_fetcher_with_policy(max_bytes: usize, policy: SsrfPolicy) -> BookArchiveFetcher {
    Arc::new(move |url: String| {
        let policy = policy.clone();
        Box::pin(async move {
            let parsed = Url::parse(&url).map_err(map_book_err)?;
            let client =
                GuardedClient::new(policy, ProxyConfig::of_process(), Duration::from_secs(20))
                    .map_err(map_book_err)?;
            let mut headers = HeaderMap::new();
            headers.insert(
                header::ACCEPT,
                HeaderValue::from_static("application/epub+zip, application/octet-stream;q=0.9"),
            );
            headers.insert(
                header::USER_AGENT,
                HeaderValue::from_static("OneUptime-Home (+https://oneuptime.com/books)"),
            );
            let mut resp = client
                .send(Method::GET, parsed, headers, Bytes::new())
                .await
                .map_err(map_book_err)?;
            if !resp.status().is_success() {
                return Err(BookError::Unavailable(format!(
                    "Fetching book returned HTTP {}",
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
            let initial_cap = resp
                .content_length()
                .and_then(|len| usize::try_from(len).ok())
                .unwrap_or(0)
                .min(max_bytes)
                .min(64 * 1024);
            let mut bytes = Vec::with_capacity(initial_cap);
            while let Some(chunk) = resp.chunk().await.map_err(map_book_err)? {
                if bytes.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(BookError::Unavailable(
                        "The book exceeded the byte limit while downloading.".to_string(),
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        })
    })
}

/// Builds the bounded, HTTPS-only, SSRF-guarded, redirect-refusing HTTP EPUB fetcher used by
/// [`BookStore::new_http`].
pub fn http_epub_fetcher(max_bytes: usize) -> BookArchiveFetcher {
    let policy = SsrfPolicy {
        allowed_protocols: vec!["https".to_string()],
        ..SsrfPolicy::default()
    };
    http_epub_fetcher_with_policy(max_bytes, policy)
}

impl BookStoreInner {
    async fn fetch_and_store(&self, slug: &str, book: &BookDefinition) -> InflightResult {
        let fetched = (self.fetcher)(book.epub_url.clone()).await;
        let book_owned = book.clone();
        let limits = self.limits;
        let result: Result<LoadedBook, String> = match fetched {
            Ok(bytes) => match tokio::task::spawn_blocking(move || {
                parse_epub(bytes, limits).map(|parsed| {
                    let payload = build_book_payload(&book_owned, parsed);
                    // Strings, numbers and lists of them always serialize.
                    let json = serde_json::to_string(&payload).unwrap_or_default();
                    let digest = Sha256::digest(json.as_bytes());
                    let etag = format!("\"{}\"", &URL_SAFE_NO_PAD.encode(digest)[..32]);
                    LoadedBook {
                        payload,
                        json,
                        etag,
                        loaded_at_ms: now_ms(),
                    }
                })
            })
            .await
            {
                Ok(Ok(loaded)) => Ok(loaded),
                Ok(Err(err)) => Err(err.to_string()),
                Err(err) => Err(format!("Book parsing task failed: {err}")),
            },
            Err(err) => Err(err.to_string()),
        };

        let mut guard = self.cache.lock();
        let entry = guard.entry(slug.to_string()).or_default();
        entry.inflight = None;
        match &result {
            Ok(loaded) => {
                entry.loaded = Some(loaded.clone());
                entry.last_failure = None;
            }
            Err(err) => {
                entry.last_failure = Some((now_ms(), err.clone()));
            }
        }
        result
    }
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
            inner: Arc::new(BookStoreInner {
                fetcher,
                limits,
                fresh_for_ms,
                retry_after_failure_ms,
                cache: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Loads or serves a cached book by slug. Returns `Ok(None)` for unknown slugs.
    pub async fn get_book(&self, slug: &str) -> Result<Option<LoadedBook>, BookError> {
        let Some(book) = home_catalog().book_by_slug(slug) else {
            return Ok(None);
        };
        let now = now_ms();
        let waiter_or_leader: Option<watch::Receiver<Option<InflightResult>>>;
        let leader_tx: Option<watch::Sender<Option<InflightResult>>>;
        {
            let mut guard = self.inner.cache.lock();
            let entry = guard.entry(slug.to_string()).or_default();
            let backing_off = entry.last_failure.as_ref().filter(|(failed_at, _)| {
                now.saturating_sub(*failed_at) < self.inner.retry_after_failure_ms
            });
            if let Some(ref loaded) = entry.loaded {
                let stale = now.saturating_sub(loaded.loaded_at_ms) >= self.inner.fresh_for_ms;
                if stale && backing_off.is_none() && entry.inflight.is_none() {
                    // Serve stale immediately while a single background refresh runs.
                    let (tx, rx) = watch::channel(None);
                    entry.inflight = Some(rx);
                    let inner = Arc::clone(&self.inner);
                    let slug_owned = slug.to_string();
                    tokio::spawn(async move {
                        let outcome = inner.fetch_and_store(&slug_owned, book).await;
                        let _ = tx.send(Some(outcome));
                    });
                }
                return Ok(Some(loaded.clone()));
            }
            if let Some(ref rx) = entry.inflight {
                waiter_or_leader = Some(rx.clone());
                leader_tx = None;
            } else if let Some((_, error)) = backing_off {
                return Err(BookError::Unavailable(error.clone()));
            } else {
                let (tx, rx) = watch::channel(None);
                entry.inflight = Some(rx);
                waiter_or_leader = None;
                leader_tx = Some(tx);
            }
        }

        if let Some(mut rx) = waiter_or_leader {
            let outcome = match rx.wait_for(Option::is_some).await {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            };
            return match outcome {
                Some(Ok(loaded)) => Ok(Some(loaded)),
                Some(Err(err)) => Err(BookError::Unavailable(err)),
                None => Err(BookError::Unavailable(
                    "In-flight book load ended unexpectedly.".to_string(),
                )),
            };
        }

        let outcome = self.inner.fetch_and_store(slug, book).await;
        if let Some(tx) = leader_tx {
            let _ = tx.send(Some(outcome.clone()));
        }
        match outcome {
            Ok(loaded) => Ok(Some(loaded)),
            Err(err) => Err(BookError::Unavailable(err)),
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

    /// The archive with `bytes` written at `at`.
    fn patched(mut archive: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
        archive[at..at + bytes.len()].copy_from_slice(bytes);
        archive
    }

    /// Where the archive's central directory starts.
    fn directory_offset(archive: &[u8]) -> usize {
        let end = archive.len() - 22;
        u32::from_le_bytes([
            archive[end + 16],
            archive[end + 17],
            archive[end + 18],
            archive[end + 19],
        ]) as usize
    }

    /// What Node answers for a book Rust parses (as [`parsed_json`] writes it) or refuses.
    fn node_answer(
        parsed: Result<ParsedEpub, BookError>,
        payload: bool,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                let named = error.to_string().replacen("epub error: ", "EpubError: ", 1);
                return Ok(serde_json::json!({ "error": named }));
            }
        };
        let mut answer = serde_json::json!({ "parsed": parsed_json(&parsed)? });
        if payload {
            let book = home_catalog()
                .book_by_slug("back-to-metal")
                .ok_or("back-to-metal is not in the catalog")?;
            answer["payload"] = serde_json::to_string(&build_book_payload(book, parsed))?.into();
        }
        Ok(answer)
    }

    /// A parsed book as Node's parser returns one.
    fn parsed_json(parsed: &ParsedEpub) -> Result<serde_json::Value, serde_json::Error> {
        let metadata = &parsed.metadata;
        Ok(serde_json::json!({
            "metadata": {
                "title": metadata.title,
                "creator": metadata.creator,
                "publisher": metadata.publisher,
                "language": metadata.language,
                "description": metadata.description,
                "identifier": metadata.identifier,
                "modified": metadata.modified,
            },
            "sections": serde_json::to_value(&parsed.sections)?,
            "toc": serde_json::to_value(&parsed.toc)?,
        }))
    }

    /// Node's Epub.ts parsed each of these books (within each one's limits), or refused it;
    /// for the first, the payload is BookStore's JSON byte for byte, as its ETag hashes it.
    #[test]
    fn each_book_reads_as_node_s_parser_reads_it() -> Result<(), Box<dyn std::error::Error>> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/books/node-epubs.json"))?;
        let cases = cases.as_array().ok_or("no cases")?;
        assert!(cases.len() > 10);
        for case in cases {
            let name = case["name"].as_str().unwrap_or_default();
            let files: Vec<(&str, &[u8], bool)> = case["files"]
                .as_object()
                .ok_or("a case without files")?
                .iter()
                .map(|(path, content)| {
                    let content = content.as_str().unwrap_or_default().as_bytes();
                    (path.as_str(), content, path != "mimetype")
                })
                .collect();
            let limit = |key: &str, default: usize| {
                case["limits"][key]
                    .as_u64()
                    .map_or(default, |limit| limit as usize)
            };
            let defaults = EpubLimits::default();
            let limits = EpubLimits {
                max_sections: limit("maxSections", defaults.max_sections),
                max_section_html_bytes: limit(
                    "maxSectionHtmlBytes",
                    defaults.max_section_html_bytes,
                ),
                ..defaults
            };
            let payload = case["node"]["payload"].is_string();
            let rust = node_answer(parse_epub(build_test_zip(&files), limits), payload)?;
            assert_eq!(rust, case["node"], "{name}");
        }
        Ok(())
    }

    /// Node's normalizeZipPath, sectionIdForPath and ZipArchive.readText on each case.
    #[test]
    fn paths_and_entries_are_read_as_node_reads_them() -> Result<(), Box<dyn std::error::Error>> {
        use crate::book_markup::tests::{cases, node_answers, text};
        let answers = node_answers()?;
        for case in cases(&answers, "normalizeZipPath")? {
            let normalized = normalize_zip_path(text(&case[0]));
            assert_eq!(
                normalized.map_or(serde_json::Value::Null, Into::into),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&answers, "sectionIdForPath")? {
            assert_eq!(
                section_id_for_path(text(&case[0])),
                text(&case[1]),
                "{}",
                case[0]
            );
        }
        let entries: Vec<(String, String)> =
            serde_json::from_value(answers["zipEntries"]["entries"].clone())?;
        let files: Vec<(&str, &[u8], bool)> = entries
            .iter()
            .map(|(name, content)| (name.as_str(), content.as_bytes(), true))
            .collect();
        let archive = ZipArchive::open(build_test_zip(&files), EpubLimits::default())?;
        let reads: Vec<(String, Option<String>)> =
            serde_json::from_value(answers["zipEntries"]["reads"].clone())?;
        assert!(!reads.is_empty());
        for (name, node) in reads {
            assert_eq!(archive.read_text(&name)?, node, "{name}");
        }
        Ok(())
    }

    /// Each archive Node's ZipArchive refuses, for the reason it gives.
    #[test]
    fn a_damaged_archive_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let limits = EpubLimits::default();
        let one = || build_test_zip(&[("a.txt", b"hello", false)]);
        // The ZIP error the archive is refused for, as Node's ZipError says it.
        let refusal = |error: BookError| error.to_string().replacen("zip error: ", "", 1);
        let open = |archive: Vec<u8>, limits: EpubLimits| {
            ZipArchive::open(archive, limits)
                .err()
                .map(refusal)
                .unwrap_or_default()
        };
        let read = |archive: Vec<u8>, limits: EpubLimits| {
            ZipArchive::open(archive, limits)
                .and_then(|zip| zip.read_text("a.txt"))
                .err()
                .map(refusal)
                .unwrap_or_default()
        };

        let small = EpubLimits {
            max_archive_bytes: 10,
            ..limits
        };
        assert_eq!(
            open(one(), small),
            "Archive is 113 bytes, above the 10 byte limit."
        );
        assert_eq!(open(vec![0; 21], limits), "Not a ZIP archive: too short.");
        assert_eq!(
            open(vec![0; 40], limits),
            "Not a ZIP archive: no end of central directory."
        );
        let end = one().len() - 22;
        assert_eq!(
            open(patched(one(), end + 4, &[1, 0]), limits),
            "Multi-disk ZIP archives are not supported."
        );
        assert_eq!(
            open(patched(one(), end + 10, &[0xff, 0xff]), limits),
            "ZIP64 archives are not supported."
        );
        assert_eq!(
            open(patched(one(), end + 16, &[0xff; 4]), limits),
            "ZIP64 archives are not supported."
        );
        let few = EpubLimits {
            max_entries: 0,
            ..limits
        };
        assert_eq!(
            open(one(), few),
            "Archive has 1 entries, above the 0 entry limit."
        );
        assert_eq!(
            open(patched(one(), end + 16, &999_999u32.to_le_bytes()), limits),
            "Central directory lies outside the archive."
        );
        assert_eq!(
            open(patched(one(), end + 10, &[2, 0]), limits),
            "Central directory is truncated."
        );
        let directory = directory_offset(&one());
        assert_eq!(
            open(patched(one(), directory, &[0]), limits),
            "Central directory entry has a bad signature."
        );
        assert_eq!(
            open(
                patched(one(), directory + 28, &5000u16.to_le_bytes()),
                limits
            ),
            "Central directory entry is truncated."
        );

        assert_eq!(
            read(patched(one(), directory + 8, &[1, 0]), limits),
            "Entry \"a.txt\" is encrypted."
        );
        let tight = EpubLimits {
            max_entry_bytes: 4,
            ..limits
        };
        assert_eq!(
            read(one(), tight),
            "Entry \"a.txt\" is 5 bytes, above the 4 byte limit."
        );
        assert_eq!(
            read(
                patched(one(), directory + 42, &500u32.to_le_bytes()),
                limits
            ),
            "Entry \"a.txt\" has no local header."
        );
        assert_eq!(
            read(patched(one(), 0, &[0]), limits),
            "Entry \"a.txt\" has a bad local header."
        );
        assert_eq!(
            read(
                patched(one(), directory + 20, &5000u32.to_le_bytes()),
                limits
            ),
            "Entry \"a.txt\" is truncated."
        );
        assert_eq!(
            read(patched(one(), directory + 10, &[99, 0]), limits),
            "Entry \"a.txt\" uses unsupported compression method 99."
        );
        assert_eq!(
            read(patched(one(), directory + 24, &[6, 0, 0, 0]), limits),
            "Entry \"a.txt\" has the wrong size."
        );
        assert_eq!(
            read(patched(one(), 35, b"j"), limits),
            "Entry \"a.txt\" failed its CRC-32 check."
        );
        // Inflating more than the entry says it holds, or a stream that is no deflate.
        let deflated = || build_test_zip(&[("a.txt", &[b'A'; 200], true)]);
        let understated = patched(
            deflated(),
            directory_offset(&deflated()) + 24,
            &5u32.to_le_bytes(),
        );
        assert_eq!(
            read(understated, limits),
            "Entry \"a.txt\" could not be inflated."
        );
        let mut garbled = deflated();
        garbled[35] ^= 0xff;
        garbled[36] ^= 0xff;
        assert!(read(garbled, limits).starts_with("Entry \"a.txt\""));
        assert!(read_u16_le(&[1], 0).is_err());
        assert!(read_u32_le(&[1, 2], 0).is_err());
        Ok(())
    }

    /// The depth of a table of contents: how many levels of entries it has.
    fn toc_depth(entries: &[BookTocEntry]) -> usize {
        entries
            .iter()
            .map(|entry| 1 + toc_depth(&entry.children))
            .max()
            .unwrap_or_default()
    }

    /// Node's readers recurse without a bound (and throw a RangeError a few thousand levels
    /// down); Rust's stop 32 levels below the top, so no book can exhaust a thread's stack.
    #[test]
    fn a_table_of_contents_is_read_no_deeper_than_its_bound(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let nested =
            |open: &str, close: &str, levels: usize| open.repeat(levels) + &close.repeat(levels);
        let nav = format!(
            "<html><body><nav epub:type=\"toc\">{}</nav></body></html>",
            nested("<ol><li><a href=\"a.xhtml\">x</a>", "</li></ol>", 40)
        );
        let ncx = format!(
            "<ncx><navMap>{}</navMap></ncx>",
            nested(
                "<navPoint><navLabel><text>x</text></navLabel><content src=\"a.xhtml\"/>",
                "</navPoint>",
                40
            )
        );
        let section = "<html><body><h1>A</h1></body></html>";
        for (properties, toc) in [("properties=\"nav\"", nav), ("", ncx)] {
            let opf = format!(
                "<package><manifest><item id=\"toc\" href=\"toc\" media-type=\"{}\" {properties}/>\
                 <item id=\"a\" href=\"a.xhtml\" media-type=\"application/xhtml+xml\"/></manifest>\
                 <spine toc=\"toc\"><itemref idref=\"a\"/></spine></package>",
                if properties.is_empty() {
                    "application/x-dtbncx+xml"
                } else {
                    "application/xhtml+xml"
                }
            );
            let parsed = parse_epub(
                build_test_zip(&[
                    ("META-INF/container.xml", b"<container><rootfiles><rootfile full-path=\"content.opf\"/></rootfiles></container>", true),
                    ("content.opf", opf.as_bytes(), true),
                    ("toc", toc.as_bytes(), true),
                    ("a.xhtml", section.as_bytes(), true),
                ]),
                EpubLimits::default(),
            )?;
            assert_eq!(toc_depth(&parsed.toc), MAX_TOC_DEPTH + 1, "{properties}");
        }
        Ok(())
    }

    /// Node's buildBookPayload: what the EPUB leaves out, the catalog says.
    #[test]
    fn the_payload_falls_back_to_the_catalog() -> Result<(), Box<dyn std::error::Error>> {
        let book = home_catalog()
            .book_by_slug("back-to-metal")
            .ok_or("back-to-metal is not in the catalog")?;
        let parsed = ParsedEpub {
            metadata: BookMetadata {
                description: "Custom Desc".to_string(),
                publisher: "Custom Pub".to_string(),
                language: "fr".to_string(),
                ..BookMetadata::default()
            },
            sections: Vec::new(),
            toc: Vec::new(),
        };
        let payload = build_book_payload(book, parsed);
        assert_eq!(payload.title, book.title);
        assert_eq!(payload.author, book.author);
        assert_eq!(payload.subtitle, "Custom Desc");
        assert_eq!(payload.publisher, "Custom Pub");
        assert_eq!(payload.language, "fr");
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
            )
            .route(
                "/redirect.epub",
                axum::routing::get(|| async {
                    (StatusCode::FOUND, [(header::LOCATION, "/ok.epub")])
                }),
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

        let loopback_policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        };
        let fetcher = http_epub_fetcher_with_policy(1024 * 1024, loopback_policy.clone());
        let downloaded = fetcher(format!("http://{addr}/ok.epub")).await?;
        assert!(!downloaded.is_empty());
        assert!(fetcher(format!("http://{addr}/missing.epub"))
            .await
            .is_err());
        // Redirects are never followed even when loopback is allowlisted.
        assert!(fetcher(format!("http://{addr}/redirect.epub"))
            .await
            .is_err());

        // Production http_epub_fetcher refuses non-HTTPS, loopback, and metadata targets.
        let strict_fetcher = http_epub_fetcher(1024 * 1024);
        assert!(strict_fetcher(format!("http://{addr}/ok.epub"))
            .await
            .is_err());
        assert!(strict_fetcher(format!("https://{addr}/ok.epub"))
            .await
            .is_err());
        assert!(
            strict_fetcher("https://169.254.169.254/latest/meta-data".into())
                .await
                .is_err()
        );

        let small_fetcher = http_epub_fetcher_with_policy(16, loopback_policy);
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

        // Cached failure backoff hits early error path on 2nd call
        let fail_fetcher: BookArchiveFetcher =
            Arc::new(|_| Box::pin(async { Err(BookError::Unavailable("offline".into())) }));
        let fail_store =
            BookStore::with_fetcher(fail_fetcher, EpubLimits::default(), 60_000, 60_000);
        assert!(fail_store.get_book("back-to-metal").await.is_err());
        assert!(fail_store.get_book("back-to-metal").await.is_err());
        Ok(())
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

    #[tokio::test]
    async fn book_store_coalesces_concurrent_cold_fetches() -> Result<(), Box<dyn std::error::Error>>
    {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let epub = minimal_epub_bytes();

        let fetcher: BookArchiveFetcher = {
            let calls = Arc::clone(&calls);
            let gate = Arc::clone(&gate);
            let started = Arc::clone(&started);
            Arc::new(move |_| {
                let calls = Arc::clone(&calls);
                let gate = Arc::clone(&gate);
                let started = Arc::clone(&started);
                let data = epub.clone();
                Box::pin(async move {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    started.notify_waiters();
                    gate.notified().await;
                    Ok(data)
                })
            })
        };
        let store = Arc::new(BookStore::with_fetcher(
            fetcher,
            EpubLimits::default(),
            60_000,
            60_000,
        ));

        let s1 = Arc::clone(&store);
        let t1 = tokio::spawn(async move { s1.get_book("back-to-metal").await });
        started.notified().await;
        let s2 = Arc::clone(&store);
        let t2 = tokio::spawn(async move { s2.get_book("back-to-metal").await });
        tokio::task::yield_now().await;
        gate.notify_waiters();

        let b1 = joined(t1).await??.ok_or("first caller got none")?;
        let b2 = joined(t2).await??.ok_or("second caller got none")?;
        assert_eq!(b1.etag, b2.etag);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn book_store_serves_stale_immediately_while_refreshing_in_background(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let release_refresh = Arc::new(tokio::sync::Notify::new());
        let refresh_started = Arc::new(tokio::sync::Notify::new());
        let epub = minimal_epub_bytes();

        let fetcher: BookArchiveFetcher = {
            let calls = Arc::clone(&calls);
            let release_refresh = Arc::clone(&release_refresh);
            let refresh_started = Arc::clone(&refresh_started);
            Arc::new(move |_| {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let release_refresh = Arc::clone(&release_refresh);
                let refresh_started = Arc::clone(&refresh_started);
                let data = epub.clone();
                Box::pin(async move {
                    if n > 0 {
                        refresh_started.notify_waiters();
                        release_refresh.notified().await;
                    }
                    Ok(data)
                })
            })
        };
        let store = BookStore::with_fetcher(fetcher, EpubLimits::default(), 0, 60_000);
        let first = store
            .get_book("back-to-metal")
            .await?
            .ok_or("initial book missing")?;
        // Second call sees a stale copy and returns immediately without waiting for release_refresh.
        let second = tokio::time::timeout(Duration::from_secs(1), store.get_book("back-to-metal"))
            .await??
            .ok_or("stale book missing")?;
        assert_eq!(first.etag, second.etag);
        refresh_started.notified().await;
        // Concurrent third call does not spawn a second refresh.
        let _ = store.get_book("back-to-metal").await?;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        release_refresh.notify_waiters();
        Ok(())
    }

    #[test]
    fn parse_epub_enforces_aggregate_total_html_byte_limit() {
        let ch1 = format!("<html><body><p>{}</p></body></html>", "a".repeat(200));
        let ch2 = format!("<html><body><p>{}</p></body></html>", "b".repeat(200));
        let container = r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        let opf = r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test</dc:title></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
        let zip = build_test_zip(&[
            ("mimetype", b"application/epub+zip", false),
            ("META-INF/container.xml", container.as_bytes(), true),
            ("OEBPS/content.opf", opf.as_bytes(), true),
            ("OEBPS/c1.xhtml", ch1.as_bytes(), true),
            ("OEBPS/c2.xhtml", ch2.as_bytes(), true),
        ]);
        let limits = EpubLimits {
            max_section_html_bytes: 1024,
            max_total_html_bytes: 300,
            ..EpubLimits::default()
        };
        let err = parse_epub(zip, limits);
        assert!(err.is_err());
        if let Err(err) = err {
            assert!(err.to_string().contains("total HTML limit"), "{err}");
        }
    }
}
