//! What one object holds: its format, its fields, the sensitive data in them (Node's
//! `Server/Utils/DataSecurity/Content/ContentClassifier.ts`, but for the fields of records, which
//! are [`crate::content_fields`]).
//!
//! Given an object's name and its first bytes, this decides what the bytes are and reads them that
//! way:
//!
//! - gzip (by its magic number, whatever the name) is inflated first, within
//!   [`MAX_DECOMPRESSED_BYTES`];
//! - images, Parquet, Avro, PDF and other binary formats - and anything with NUL bytes in it - are
//!   not read, and say so in a warning: "not scanned: Parquet is not supported yet";
//! - text is decoded as UTF-8 (UTF-16 with a byte order mark), at most [`MAX_TEXT_LENGTH`]
//!   characters of it, and read by its extension or, without one, by how it starts: CSV and TSV
//!   by column, JSON and JSON lines by path, .env / .ini / .properties / TOML by key, YAML by key,
//!   XML and HTML as their text, keys and certificates (.pem, .key) and everything else - logs,
//!   notes - as free text (`text_readers`).
//!
//! Structured data is classified field by field, so a location is a field's path
//! ("customers[].email"); free text is classified as a whole, its lines counted as records, and its
//! location is "" - the caller names the object. Every High match feeds the scan's fingerprints;
//! fields named for passwords are checked for passwords kept as they are.
//!
//! - Office documents (DOCX, XLSX, PPTX) are opened inside strict ZIP bounds (`zip_reader` and
//!   `office_documents`): Word and PowerPoint as free text, Excel as tabular sheets; non-Office
//!   ZIP archives are answered "not scanned: a ZIP archive is not supported yet".
//! - The names-and-addresses model: it is not run here. What it found in a content's free text can
//!   be given ([`ContentScan::recognitions`]), as Node's `classifyContent` takes it; with none, no
//!   person's name or postal address is found in free text, as in a scan without the model.

use crate::content_fields::{
    classify_collected_fields, holds_sensitive_value_in, DataStoreLocationKind, FieldsScan,
    LocationFindings,
};
use crate::data_confidence::DataConfidence;
use crate::field_classifier::{FieldClassification, ModelRecognitions};
use crate::finding_tally::{DataTypeTally, DataTypeTallyJson, FoundValue};
use crate::fingerprint::FingerprintAccumulator;
use crate::js::{JsStr, JsString};
use crate::office_documents::{
    get_office_kind, read_presentation, read_word_document, read_workbook, OfficeKind,
};
use crate::path_pattern::{object_extension, without_gzip_suffix};
use crate::shadow_count::{ShadowCounts, ShadowDetector};
use crate::text_readers::{
    markup_to_text, read_delimited, read_json, read_json_lines, read_key_value, read_yaml,
    StructuredRead,
};
use crate::text_scanner::{find_in, Scanner, TextScanOptions, MAX_SCANNED_TEXT_LENGTH};
use crate::unplaced_fields::UnplacedField;
use crate::zip_reader::{ZipError, ZipReader};
use ou_config::limits::MAX_GZIP_STREAMS;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io::Read;

/// What an object's bytes were read as (`ContentFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContentFormat {
    /// No bytes.
    Empty,
    /// Comma-separated values.
    #[serde(rename = "CSV")]
    Csv,
    /// Tab-separated values.
    #[serde(rename = "TSV")]
    Tsv,
    /// One JSON document.
    #[serde(rename = "JSON")]
    Json,
    /// A JSON value a line.
    #[serde(rename = "JSON lines")]
    JsonLines,
    /// .env, .ini, .properties, TOML.
    #[serde(rename = "Key-value")]
    KeyValue,
    /// YAML.
    #[serde(rename = "YAML")]
    Yaml,
    /// XML.
    #[serde(rename = "XML")]
    Xml,
    /// HTML.
    #[serde(rename = "HTML")]
    Html,
    /// A Word document (DOCX).
    #[serde(rename = "DOCX")]
    Word,
    /// An Excel workbook (XLSX).
    #[serde(rename = "XLSX")]
    Excel,
    /// A PowerPoint presentation (PPTX).
    #[serde(rename = "PPTX")]
    PowerPoint,
    /// A key or a certificate, or a key store.
    #[serde(rename = "Key file")]
    KeyFile,
    /// Free text: logs, notes.
    Text,
    /// Not read: binary, or a format not supported yet.
    Unsupported,
}

impl ContentFormat {
    /// As a scan stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "Empty",
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Json => "JSON",
            Self::JsonLines => "JSON lines",
            Self::KeyValue => "Key-value",
            Self::Yaml => "YAML",
            Self::Xml => "XML",
            Self::Html => "HTML",
            Self::Word => "DOCX",
            Self::Excel => "XLSX",
            Self::PowerPoint => "PPTX",
            Self::KeyFile => "Key file",
            Self::Text => "Text",
            Self::Unsupported => "Unsupported",
        }
    }
}

impl fmt::Display for ContentFormat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The most bytes a compressed object is inflated to.
pub const MAX_DECOMPRESSED_BYTES: usize = 8 * 1024 * 1024;

/// The most characters of text read from one object.
pub const MAX_TEXT_LENGTH: usize = MAX_SCANNED_TEXT_LENGTH;

/// A text with more U+FFFD than this share of its characters is not text.
const MAX_REPLACEMENT_SHARE: f64 = 0.1;

/// How much deflate can inflate at most, a byte to this many: where reading a stream in part
/// starts (Node's `ZipReader.ts`).
const MAX_DEFLATE_RATIO: usize = 1032;

const CSV_EXTENSIONS: &[&str] = &["csv"];
const TSV_EXTENSIONS: &[&str] = &["tsv", "tab"];
const JSON_EXTENSIONS: &[&str] = &["json", "geojson", "har", "ipynb", "webmanifest"];
const JSON_LINES_EXTENSIONS: &[&str] = &["ndjson", "jsonl", "ldjson", "jsonlines"];
const KEY_VALUE_EXTENSIONS: &[&str] = &["env", "ini", "cfg", "conf", "cnf", "properties", "toml"];
const YAML_EXTENSIONS: &[&str] = &["yaml", "yml"];
const XML_EXTENSIONS: &[&str] = &["xml", "svg", "rss", "atom", "plist", "xsd", "wsdl"];
const HTML_EXTENSIONS: &[&str] = &["html", "htm", "xhtml"];

/// Text that is only text, never sniffed: "[2026-10-27] ..." is a log line.
const TEXT_EXTENSIONS: &[&str] = &[
    "log", "txt", "text", "md", "markdown", "rst", "out", "err", "trace",
];

/// Keys and certificates, read as text: a private key block is a finding.
const KEY_FILE_EXTENSIONS: &[&str] =
    &["pem", "key", "crt", "cer", "csr", "pub", "ppk", "asc", "p8"];

/// Key stores in binary: a private key container, found by its name.
const KEY_STORE_EXTENSIONS: &[(&str, &str)] = &[
    ("p12", "PKCS #12 key store"),
    ("pfx", "PKCS #12 key store"),
    ("jks", "Java key store"),
    ("keystore", "Java key store"),
    ("bks", "Bouncy Castle key store"),
];

/// Names that are key-value files whatever their extension.
const KEY_VALUE_NAMES: &[&str] = &[
    "credentials",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".my.cnf",
    ".s3cfg",
];

/// The magic number of a format that is not text: the format as a scan's warning names it, its
/// bytes, and where they are.
struct BinarySignature {
    format: &'static str,
    bytes: &'static [u8],
    offset: usize,
}

const fn signature(format: &'static str, bytes: &'static [u8]) -> BinarySignature {
    BinarySignature {
        format,
        bytes,
        offset: 0,
    }
}

/// The magic numbers of formats that are not text (`BINARY_SIGNATURES`).
const BINARY_SIGNATURES: &[BinarySignature] = &[
    signature("PNG image", &[0x89, 0x50, 0x4e, 0x47]),
    signature("JPEG image", &[0xff, 0xd8, 0xff]),
    signature("GIF image", &[0x47, 0x49, 0x46, 0x38]),
    BinarySignature {
        format: "WebP image",
        bytes: &[0x57, 0x45, 0x42, 0x50],
        offset: 8,
    },
    signature("TIFF image", &[0x49, 0x49, 0x2a, 0x00]),
    signature("TIFF image", &[0x4d, 0x4d, 0x00, 0x2a]),
    signature("PDF", &[0x25, 0x50, 0x44, 0x46, 0x2d]),
    signature("Parquet", &[0x50, 0x41, 0x52, 0x31]),
    signature("Avro", &[0x4f, 0x62, 0x6a, 0x01]),
    signature("ORC", &[0x4f, 0x52, 0x43]),
    signature("Arrow", &[0x41, 0x52, 0x52, 0x4f, 0x57, 0x31]),
    signature(
        "SQLite database",
        &[0x53, 0x51, 0x4c, 0x69, 0x74, 0x65, 0x20, 0x66],
    ),
    signature(
        "Office 97-2003 document",
        &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1],
    ),
    signature("bzip2", &[0x42, 0x5a, 0x68]),
    signature("xz", &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00]),
    signature("Zstandard", &[0x28, 0xb5, 0x2f, 0xfd]),
    signature("7z archive", &[0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c]),
    signature("RAR archive", &[0x52, 0x61, 0x72, 0x21]),
    signature("ELF executable", &[0x7f, 0x45, 0x4c, 0x46]),
    signature("WebAssembly", &[0x00, 0x61, 0x73, 0x6d]),
    BinarySignature {
        format: "MP4 video",
        bytes: &[0x66, 0x74, 0x79, 0x70],
        offset: 4,
    },
    signature("Ogg media", &[0x4f, 0x67, 0x67, 0x53]),
    signature("FLAC audio", &[0x66, 0x4c, 0x61, 0x43]),
    signature("MP3 audio", &[0x49, 0x44, 0x33]),
    signature("Java class file", &[0xca, 0xfe, 0xba, 0xbe]),
];

/// How a content scan reads: its detectors, what the model found, and the drafts it runs in
/// shadow.
#[derive(Clone, Copy)]
pub struct ContentScan<'a> {
    /// The scan's detectors, with what the project turned off, allowed and added.
    pub scanner: &'a Scanner,
    /// What the names-and-addresses model found in the content's free text and free-text fields,
    /// by text, when it read them; none for a scan without the model.
    pub recognitions: Option<&'a dyn ModelRecognitions>,
    /// The drafts the scan runs in shadow, none for most scans.
    pub shadow_detectors: &'a [ShadowDetector],
}

impl<'a> ContentScan<'a> {
    /// A content scan with no model and no drafts.
    pub fn new(scanner: &'a Scanner) -> Self {
        Self {
            scanner,
            recognitions: None,
            shadow_detectors: &[],
        }
    }

    fn fields(&self, location_kind: DataStoreLocationKind) -> FieldsScan<'a> {
        FieldsScan {
            scanner: self.scanner,
            location_kind,
            recognitions: self.recognitions,
            shadow_detectors: self.shadow_detectors,
        }
    }
}

impl fmt::Debug for ContentScan<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContentScan")
            .field("has_recognitions", &self.recognitions.is_some())
            .field("shadow_detectors", &self.shadow_detectors.len())
            .finish_non_exhaustive()
    }
}

/// What one object holds (`ContentClassification`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentClassification {
    /// What its bytes were read as.
    pub format: ContentFormat,
    /// Where it holds sensitive data: its fields, or "" for its free text.
    pub locations: Vec<LocationFindings>,
    /// How many records it holds: rows, lines, documents.
    pub record_count: usize,
    /// How many of them hold a sensitive value, by a confident finding.
    pub records_with_sensitive: usize,
    /// Fields named for passwords whose values are not hashes.
    pub plaintext_password_fields: Vec<String>,
    /// What could not be read, and why.
    pub warnings: Vec<String>,
    /// Fields no detector placed, described without their values: structured content's only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplaced_fields: Option<Vec<UnplacedField>>,
    /// What the drafts run in shadow would find in its fields: structured content's only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_counts: Option<ShadowCounts>,
}

/// The findings of a text with no fields (`FreeTextClassification`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FreeTextClassification {
    /// One per data type found, in the order they were first found.
    pub classifications: Vec<FieldClassification>,
    /// How many lines hold anything.
    pub lines: usize,
    /// How many of them hold a confident, real finding.
    pub lines_with_sensitive: usize,
}

fn count_non_empty_lines(text: JsStr<'_>) -> usize {
    let mut lines = 0;
    let mut has_content = false;
    for unit in text.units() {
        if *unit == 10 {
            lines += usize::from(has_content);
            has_content = false;
        } else if !matches!(unit, 32 | 9 | 13) {
            has_content = true;
        }
    }
    lines + usize::from(has_content)
}

/// The findings of a text with no fields (`classifyFreeText`): one per data type, keeping the
/// confidence each match earned on its own (a field's share of matches means nothing in a log),
/// with the lines that held each as its values.
#[cfg(any(test, feature = "testkit"))]
pub fn classify_free_text(
    text: &str,
    scan: &ContentScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
) -> FreeTextClassification {
    classify_free_text_in(JsString::from(text).as_js(), scan, fingerprints)
}

fn classify_free_text_in(
    text: JsStr<'_>,
    scan: &ContentScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
) -> FreeTextClassification {
    let bounded = text.slice_to(MAX_TEXT_LENGTH);
    let lines = count_non_empty_lines(bounded);
    if lines == 0 {
        return FreeTextClassification::default();
    }
    let written = bounded.to_string();
    let recognized = scan
        .recognitions
        .and_then(|recognitions| recognitions.recognized_in(&written))
        .unwrap_or_default();
    let matches = find_in(
        bounded,
        scan.scanner,
        &TextScanOptions {
            hinted_data_type_ids: &[],
            recognized,
        },
    );
    let mut tallies: Vec<DataTypeTally> = Vec::new();
    let mut tally_of: HashMap<String, usize> = HashMap::new();
    let mut last_line_of: HashMap<String, usize> = HashMap::new();
    let mut lines_of: HashMap<String, usize> = HashMap::new();
    let mut line = 0;
    let mut position = 0;
    // The first line feed at or after `position`, once looked for: Node looks for it again for
    // every match, which reads a long line once a match.
    let mut next_line_feed: Option<Option<usize>> = None;
    let mut last_sensitive_line: Option<usize> = None;
    let mut lines_with_sensitive = 0;
    for found in &matches {
        // The line the match starts on, counted from the last one.
        loop {
            let line_feed = match next_line_feed {
                Some(known) => known,
                None => {
                    let found_at = bounded.index_of_unit(10, position);
                    next_line_feed = Some(found_at);
                    found_at
                }
            };
            match line_feed {
                Some(line_feed) if line_feed < found.start => {
                    line += 1;
                    position = line_feed + 1;
                    next_line_feed = None;
                }
                _ => break,
            }
        }
        let at = *tally_of
            .entry(found.data_type_id.clone())
            .or_insert_with(|| {
                tallies.push(DataTypeTally::new(&found.data_type_id));
                tallies.len() - 1
            });
        let normalized = JsString::from(found.normalized.as_str());
        let raw = bounded.slice(found.start, found.end);
        if let Some(tally) = tallies.get_mut(at) {
            tally.count(
                normalized.as_js(),
                if raw.is_empty() {
                    normalized.as_js()
                } else {
                    raw
                },
                &FoundValue {
                    normalized: "",
                    confidence: found.confidence,
                    is_test_value: found.is_test_value,
                    raw: "",
                    is_from_model: found.is_from_model,
                    is_from_context: found.is_from_context,
                },
            );
        }
        if found.is_test_value {
            continue;
        }
        if last_line_of.get(&found.data_type_id) != Some(&line) {
            last_line_of.insert(found.data_type_id.clone(), line);
            *lines_of.entry(found.data_type_id.clone()).or_default() += 1;
        }
        // A name is too common to say two stores hold the same data: the model's, a query
        // parameter's (#11034).
        if !found.is_from_model && !found.is_from_field_name {
            fingerprints.add_match(found);
        }
        if found.confidence.is_confident_enough() && last_sensitive_line != Some(line) {
            last_sensitive_line = Some(line);
            lines_with_sensitive += 1;
        }
    }
    let classifications = tallies
        .iter()
        .map(|tally| {
            let with_match = lines.min(lines_of.get(tally.data_type_id()).copied().unwrap_or(0));
            FieldClassification {
                found: tally.to_json(),
                match_ratio: with_match as f64 / lines as f64,
                value_count: lines,
                values_with_match: with_match,
                is_free_text: true,
                name_hinted: false,
                found_by_name: false,
                found_by_model: tally.model_match_count() > 0,
                // Some of its values found only beside the word that names their type (#11502).
                found_by_context: tally.context_match_count() > 0,
                matched_value_indexes: None,
            }
        })
        .collect();
    FreeTextClassification {
        classifications,
        lines,
        lines_with_sensitive: lines.min(lines_with_sensitive),
    }
}

fn empty_classification(format: ContentFormat, warnings: Vec<String>) -> ContentClassification {
    ContentClassification {
        format,
        locations: Vec::new(),
        record_count: 0,
        records_with_sensitive: 0,
        plaintext_password_fields: Vec::new(),
        warnings,
        unplaced_fields: None,
        shadow_counts: None,
    }
}

fn not_supported(format: &str, mut warnings: Vec<String>) -> ContentClassification {
    warnings.push(format!("not scanned: {format} is not supported yet"));
    empty_classification(ContentFormat::Unsupported, warnings)
}

fn starts_with(bytes: &[u8], signature: &[u8], offset: usize) -> bool {
    bytes
        .get(offset..offset + signature.len())
        .is_some_and(|start| start == signature)
}

/// Whether bytes are gzip, by its magic number (`isGzipData`).
pub fn is_gzip_data(bytes: &[u8]) -> bool {
    starts_with(bytes, &[0x1f, 0x8b, 0x08], 0)
}

/// Whether bytes are a ZIP archive: a local header, or the end of an empty one (`isZip`).
pub fn is_zip(bytes: &[u8]) -> bool {
    starts_with(bytes, &[0x50, 0x4b, 0x03, 0x04], 0)
        || starts_with(bytes, &[0x50, 0x4b, 0x05, 0x06], 0)
}

/// A control character (not a tab or a line break) in the first bytes.
fn has_control_bytes(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .take(512)
        .any(|code| *code < 0x09 || (*code > 0x0d && *code < 0x20) || *code == 0x7f)
}

/// The binary format the bytes start with, by its magic number, or none (`getBinaryFormat`). A
/// short magic number that is also text ("ORC", "BZh", "PAR1") counts only with control bytes
/// after it, so a CSV whose first cell is "ORC" is text.
pub fn binary_format(bytes: &[u8]) -> Option<&'static str> {
    BINARY_SIGNATURES
        .iter()
        .find(|signature| {
            if !starts_with(bytes, signature.bytes, signature.offset) {
                return false;
            }
            let looks_like_text = signature.bytes.len() < 5
                && signature.offset == 0
                && signature
                    .bytes
                    .iter()
                    .all(|code| (0x20..0x7f).contains(code));
            !looks_like_text || has_control_bytes(bytes)
        })
        .map(|signature| signature.format)
}

/// Why gzip data was not inflated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InflateRefusal {
    /// It inflates past the most it may.
    TooLarge,
    /// It is not gzip data.
    Corrupt,
}

/// Gzip data inflated to at most `max_output` bytes, as Node's `zlib.gunzipSync` inflates it with
/// `finishFlush: Z_SYNC_FLUSH`: a stream cut short - the first bytes of a large object - gives
/// what it holds so far, and members follow one another, as many as are read anywhere. What
/// follows a member is read as another unless it starts with a zero byte, padding that ends the
/// data: anything else that is no member makes it no gzip, as Node's zlib reads it.
fn gunzip(bytes: &[u8], max_output: usize) -> Result<Vec<u8>, InflateRefusal> {
    let mut output = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut rest = bytes;
    for _ in 0..MAX_GZIP_STREAMS {
        // zlib refuses a header by its first bytes, however few of them there are: a member cut
        // short is what it held so far, but bytes no member starts with are no gzip.
        if !may_start_member(rest) {
            return Err(InflateRefusal::Corrupt);
        }
        let mut decoder = flate2::bufread::GzDecoder::new(rest);
        loop {
            match decoder.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    output.extend_from_slice(chunk.get(..read).unwrap_or_default());
                    if output.len() > max_output {
                        return Err(InflateRefusal::TooLarge);
                    }
                }
                // Cut short: what it held so far.
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(output)
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Err(InflateRefusal::Corrupt),
            }
        }
        rest = decoder.into_inner();
        if rest.first().is_none_or(|first| *first == 0) {
            return Ok(output);
        }
    }
    Err(InflateRefusal::TooLarge)
}

/// Whether bytes start a gzip member as far as zlib reads them: its magic number once there are
/// two bytes, and deflate with no flag it does not know once there are four.
fn may_start_member(bytes: &[u8]) -> bool {
    let is_magic = bytes.get(..2).is_none_or(|magic| magic == [0x1f, 0x8b]);
    let is_deflate = bytes
        .get(2..4)
        .is_none_or(|both| both == [0x08, both[1] & 0x1f]);
    is_magic && is_deflate
}

/// Gzip, inflated to at most `max_output` bytes (`gunzipBounded`, which inflates to
/// [`MAX_DECOMPRESSED_BYTES`]): a stream that would inflate further is read in part - the longest
/// prefix of it, doubled each try from one that cannot reach the limit, that still inflates within
/// it (`decompressPrefix`) - and says so. None for data that is no gzip.
pub fn gunzip_bounded(bytes: &[u8], max_output: usize) -> Option<(Vec<u8>, bool)> {
    match gunzip(bytes, max_output) {
        Ok(data) => return Some((data, false)),
        Err(InflateRefusal::Corrupt) => return None,
        Err(InflateRefusal::TooLarge) => {}
    }
    let mut prefix = 64.max(max_output / MAX_DEFLATE_RATIO);
    let mut best = Vec::new();
    loop {
        let length = prefix.min(bytes.len());
        match gunzip(bytes.get(..length).unwrap_or_default(), max_output) {
            Ok(data) => best = data,
            Err(InflateRefusal::TooLarge) => break,
            Err(InflateRefusal::Corrupt) => return None,
        }
        if length >= bytes.len() {
            break;
        }
        prefix *= 2;
    }
    Some((best, true))
}

/// Bytes as text: UTF-8, or UTF-16 after its byte order mark, at most [`MAX_TEXT_LENGTH`]
/// characters, and whether it was cut there (`decodeText`). None for bytes that are not text: a
/// NUL byte, or more replacement characters than text has.
pub fn decode_text(bytes: &[u8]) -> Option<(JsString, bool)> {
    let is_utf16_le = starts_with(bytes, &[0xff, 0xfe], 0);
    let is_utf16_be = starts_with(bytes, &[0xfe, 0xff], 0);
    if is_utf16_le || is_utf16_be {
        let length = (bytes.len() - 2).min(MAX_TEXT_LENGTH * 2);
        let body = bytes.get(2..2 + length - length % 2).unwrap_or_default();
        let units: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if is_utf16_be {
                    u16::from_be_bytes(*pair)
                } else {
                    u16::from_le_bytes(*pair)
                }
            })
            .collect();
        return Some((JsString::from(units), bytes.len() - 2 > length));
    }
    let length = bytes.len().min(MAX_TEXT_LENGTH);
    let read = bytes.get(..length).unwrap_or_default();
    if read.contains(&0) {
        return None;
    }
    let text = JsString::from(String::from_utf8_lossy(read).as_ref());
    let text = if text.as_js().at(0) == Some(0xfeff) {
        JsString::from(text.as_js().slice_from(1))
    } else {
        text
    };
    let sample = text.as_js().len().min(65_536);
    let replacements = text
        .as_js()
        .units()
        .iter()
        .take(sample)
        .filter(|unit| **unit == 0xfffd)
        .count();
    if sample > 0 && replacements as f64 / sample as f64 > MAX_REPLACEMENT_SHARE {
        return None;
    }
    Some((text, bytes.len() > length))
}

/// An object's name without its folders, lower-cased and without a `.gz` (`getBaseName`).
fn base_name(name: &str) -> String {
    let base = JsString::from(name.rsplit('/').next().unwrap_or(name));
    let base = base.as_js().to_lower_case();
    without_gzip_suffix(base.as_js()).to_string()
}

/// A key store in binary: reported by its name, as a container of keys (`keyStoreFinding`).
fn key_store_finding(label: &str) -> ContentClassification {
    ContentClassification {
        format: ContentFormat::KeyFile,
        locations: vec![LocationFindings {
            location: String::new(),
            location_kind: DataStoreLocationKind::Text,
            classifications: vec![FieldClassification {
                found: DataTypeTallyJson {
                    data_type_id: "private-key".to_string(),
                    match_count: 1,
                    test_value_count: 0,
                    confidence: DataConfidence::Medium,
                    masked_samples: vec![format!("({label})")],
                    distinct_values: 1,
                    distinct_values_capped: false,
                },
                match_ratio: 1.0,
                value_count: 1,
                values_with_match: 1,
                is_free_text: false,
                name_hinted: true,
                found_by_name: true,
                found_by_model: false,
                found_by_context: false,
                matched_value_indexes: None,
            }],
            sample_records: None,
        }],
        record_count: 1,
        records_with_sensitive: 1,
        plaintext_password_fields: Vec::new(),
        warnings: Vec::new(),
        unplaced_fields: None,
        shadow_counts: None,
    }
}

/// Free text as a classification: its lines are records, or - for a document - the document is
/// (`freeTextClassification`).
fn free_text_classification(
    format: ContentFormat,
    text: JsStr<'_>,
    is_document: bool,
    is_cut: bool,
    scan: &ContentScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
    warnings: Vec<String>,
) -> ContentClassification {
    // The last line of a cut object is cut too - unless it is the only line, when its start is all
    // there is to read.
    let text = match text.last_index_of("\n").filter(|_| is_cut) {
        Some(last_line_feed) if last_line_feed > 0 => text.slice_to(last_line_feed),
        _ => text,
    };
    let result = classify_free_text_in(text, scan, fingerprints);
    let (record_count, records_with_sensitive) = if is_document {
        (
            usize::from(result.lines > 0),
            usize::from(result.lines_with_sensitive > 0),
        )
    } else {
        (result.lines, result.lines_with_sensitive)
    };
    ContentClassification {
        format,
        locations: if result.classifications.is_empty() {
            Vec::new()
        } else {
            vec![LocationFindings {
                location: String::new(),
                location_kind: DataStoreLocationKind::Text,
                classifications: result.classifications,
                sample_records: None,
            }]
        },
        record_count,
        records_with_sensitive,
        plaintext_password_fields: Vec::new(),
        warnings,
        unplaced_fields: None,
        shadow_counts: None,
    }
}

/// The share of records a confident finding covers, as the number of them: at least one when
/// anything was found at all (`recordsCovered`).
fn records_covered(records: usize, share: f64) -> usize {
    if records == 0 || share <= 0.0 {
        return 0;
    }
    // Exact: a share of at most 1 of a count of records.
    let covered = (records as f64 * share).round() as usize;
    records.min(covered.max(1))
}

/// Fields read from structured text, classified, and any text left over
/// (`structuredClassification`).
fn structured_classification(
    format: ContentFormat,
    read: StructuredRead,
    scan: &ContentScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
    warnings: Vec<String>,
) -> ContentClassification {
    let fields = classify_collected_fields(
        read.collector.fields(),
        &scan.fields(DataStoreLocationKind::Field),
        fingerprints,
    );
    let mut locations = fields.locations;
    let mut records_with_sensitive = records_covered(read.records, fields.sensitive_share);
    if !read.leftover_text.as_js().trim().is_empty() {
        let leftover = classify_free_text_in(read.leftover_text.as_js(), scan, fingerprints);
        if leftover.lines_with_sensitive > 0 {
            records_with_sensitive =
                records_with_sensitive.max(read.records.max(1).min(leftover.lines_with_sensitive));
        }
        if !leftover.classifications.is_empty() {
            locations.push(LocationFindings {
                location: String::new(),
                location_kind: DataStoreLocationKind::Text,
                classifications: leftover.classifications,
                sample_records: None,
            });
        }
    }
    ContentClassification {
        format,
        locations,
        record_count: read.records,
        records_with_sensitive,
        plaintext_password_fields: fields.plaintext_password_fields,
        warnings,
        unplaced_fields: Some(fields.unplaced_fields),
        shadow_counts: Some(fields.shadow_counts),
    }
}

/// The format text is read as: by its extension, else by how it starts (`getTextFormat`).
fn text_format(extension: &str, base_name: &str, text: JsStr<'_>) -> ContentFormat {
    let has = |list: &[&str]| list.contains(&extension);
    if has(CSV_EXTENSIONS) {
        return ContentFormat::Csv;
    }
    if has(TSV_EXTENSIONS) {
        return ContentFormat::Tsv;
    }
    if has(JSON_EXTENSIONS) {
        return ContentFormat::Json;
    }
    if has(JSON_LINES_EXTENSIONS) {
        return ContentFormat::JsonLines;
    }
    if has(YAML_EXTENSIONS) {
        return ContentFormat::Yaml;
    }
    if has(XML_EXTENSIONS) {
        return ContentFormat::Xml;
    }
    if has(HTML_EXTENSIONS) {
        return ContentFormat::Html;
    }
    if has(KEY_FILE_EXTENSIONS) {
        return ContentFormat::KeyFile;
    }
    if has(KEY_VALUE_EXTENSIONS)
        || base_name == ".env"
        || base_name.starts_with(".env.")
        || KEY_VALUE_NAMES.contains(&base_name)
    {
        return ContentFormat::KeyValue;
    }
    if has(TEXT_EXTENSIONS) {
        return ContentFormat::Text;
    }
    // No extension that says: by how the text starts.
    let start = text.slice_to(256).trim_start();
    let lower_start = start.slice_to(32).to_lower_case();
    let lower_start = lower_start.as_js();
    // Read as JSON only when it is whole JSON or JSON lines (classify_content).
    if start.starts_with("{") || start.starts_with("[") {
        return ContentFormat::Json;
    }
    if lower_start.starts_with("<?xml") {
        return ContentFormat::Xml;
    }
    if lower_start.starts_with("<!doctype html") || lower_start.starts_with("<html") {
        return ContentFormat::Html;
    }
    ContentFormat::Text
}

fn describe_zip_refusal(error: &ZipError) -> String {
    if error.is_zip_bomb {
        format!("not scanned: refused as a zip bomb ({})", error.message)
    } else {
        format!(
            "not scanned: the ZIP archive could not be read ({})",
            error.message
        )
    }
}

fn classify_office_document(
    bytes: &[u8],
    extension: &str,
    scan: &ContentScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
    mut warnings: Vec<String>,
) -> ContentClassification {
    let mut zip = match ZipReader::open(bytes) {
        Ok(zip) => zip,
        Err(error) => {
            warnings.push(describe_zip_refusal(&error));
            return empty_classification(ContentFormat::Unsupported, warnings);
        }
    };
    let Some(kind) = get_office_kind(&zip, extension) else {
        return not_supported("a ZIP archive", warnings);
    };
    match kind {
        OfficeKind::Excel => {
            let table = match read_workbook(&mut zip, |value| {
                holds_sensitive_value_in(value, scan.scanner)
            }) {
                Ok(table) => table,
                Err(error) => {
                    warnings.push(describe_zip_refusal(&error));
                    return empty_classification(ContentFormat::Unsupported, warnings);
                }
            };
            warnings.extend(table.warnings);
            structured_classification(
                ContentFormat::Excel,
                StructuredRead {
                    collector: table.collector,
                    records: table.records,
                    leftover_text: JsString::default(),
                    is_structured: true,
                },
                scan,
                fingerprints,
                warnings,
            )
        }
        OfficeKind::Word | OfficeKind::PowerPoint => {
            let document = match if kind == OfficeKind::Word {
                read_word_document(&mut zip)
            } else {
                read_presentation(&mut zip)
            } {
                Ok(doc) => doc,
                Err(error) => {
                    warnings.push(describe_zip_refusal(&error));
                    return empty_classification(ContentFormat::Unsupported, warnings);
                }
            };
            warnings.extend(document.warnings);
            let format = if kind == OfficeKind::Word {
                ContentFormat::Word
            } else {
                ContentFormat::PowerPoint
            };
            let text = JsString::from(document.text.as_str());
            free_text_classification(
                format,
                text.as_js(),
                true,
                false,
                scan,
                fingerprints,
                warnings,
            )
        }
    }
}

/// What an object holds, from its name and its first bytes (`classifyContent`).
/// `is_truncated`: the bytes are the start of a longer object, so its last record is cut.
pub fn classify_content(
    name: &str,
    bytes: &[u8],
    is_truncated: bool,
    scan: &ContentScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
) -> ContentClassification {
    let mut warnings = Vec::new();
    let mut is_truncated = is_truncated;
    if bytes.is_empty() {
        return empty_classification(ContentFormat::Empty, warnings);
    }
    let inflated;
    let bytes = if is_gzip_data(bytes) {
        let Some((data, is_partial)) = gunzip_bounded(bytes, MAX_DECOMPRESSED_BYTES) else {
            return empty_classification(
                ContentFormat::Unsupported,
                vec!["not scanned: the gzip data could not be inflated".to_string()],
            );
        };
        if is_partial {
            is_truncated = true;
            warnings.push(format!(
                "read in part: it inflates past {MAX_DECOMPRESSED_BYTES} bytes"
            ));
        }
        if data.is_empty() {
            return empty_classification(ContentFormat::Empty, warnings);
        }
        inflated = data;
        inflated.as_slice()
    } else {
        bytes
    };
    let extension = object_extension(name);
    let base_name = base_name(name);
    if is_zip(bytes) {
        return classify_office_document(bytes, &extension, scan, fingerprints, warnings);
    }
    let key_store = KEY_STORE_EXTENSIONS
        .iter()
        .find(|(known, _)| *known == extension)
        .map(|(_, label)| *label);
    if let Some(format) = binary_format(bytes) {
        return match key_store {
            Some(label) => key_store_finding(label),
            None => not_supported(format, Vec::new()),
        };
    }
    let Some((text, is_text_cut)) = decode_text(bytes) else {
        return match key_store {
            Some(label) => key_store_finding(label),
            None => not_supported("binary content", Vec::new()),
        };
    };
    let text = text.as_js();
    let is_cut = is_truncated || is_text_cut;
    let format = text_format(&extension, &base_name, text);
    let is_sensitive = |value: JsStr<'_>| holds_sensitive_value_in(value, scan.scanner);
    let read = match format {
        ContentFormat::Csv | ContentFormat::Tsv => Some(read_delimited(
            text,
            if format == ContentFormat::Csv {
                0x2c
            } else {
                0x09
            },
            is_cut,
            is_sensitive,
        )),
        // Text that only starts like JSON - "[2026-10-27 10:00] ..." - is read as JSON only when it
        // parses; a .json file cut short is walked as far as it goes.
        ContentFormat::Json => Some(read_json(
            text,
            is_cut,
            !JSON_EXTENSIONS.contains(&extension.as_str()),
        )),
        ContentFormat::JsonLines => Some(read_json_lines(text, is_cut)),
        ContentFormat::KeyValue => Some(read_key_value(text, is_cut)),
        ContentFormat::Yaml => Some(read_yaml(text, is_cut)),
        ContentFormat::Xml | ContentFormat::Html => {
            let markup = markup_to_text(text, format == ContentFormat::Html);
            return free_text_classification(
                format,
                markup.as_js(),
                true,
                false,
                scan,
                fingerprints,
                warnings,
            );
        }
        ContentFormat::KeyFile => {
            // A key or a certificate: no name or address for the model to find.
            let without_model = ContentScan {
                recognitions: None,
                ..*scan
            };
            return free_text_classification(
                format,
                text,
                true,
                false,
                &without_model,
                fingerprints,
                warnings,
            );
        }
        _ => None,
    };
    match read {
        Some(read) if read.is_structured => {
            structured_classification(format, read, scan, fingerprints, warnings)
        }
        // Text no structured reading claimed - logs, notes - as free text.
        _ => free_text_classification(
            ContentFormat::Text,
            text,
            false,
            is_cut,
            scan,
            fingerprints,
            warnings,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn gzipped(text: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = encoder.write_all(text);
        encoder.finish().unwrap_or_default()
    }

    fn classified(name: &str, bytes: &[u8], is_truncated: bool) -> ContentClassification {
        let mut fingerprints = FingerprintAccumulator::new("key");
        classify_content(
            name,
            bytes,
            is_truncated,
            &ContentScan::new(Scanner::built_in()),
            &mut fingerprints,
        )
    }

    #[test]
    fn gzip_is_inflated_whole_in_members_or_as_far_as_it_goes() {
        let mut two = gzipped(b"hello ");
        two.extend(gzipped(b"world"));
        assert_eq!(gunzip(&two, 100), Ok(b"hello world".to_vec()));
        let one = gzipped(b"hello world, a longer text that is cut short somewhere in the middle");
        let cut = one.get(..one.len() - 12).unwrap_or_default();
        assert!(gunzip(cut, 100).is_ok_and(|text| text.starts_with(b"hello world, a longer")));
        assert_eq!(
            gunzip(one.get(..5).unwrap_or_default(), 100),
            Ok(Vec::new())
        );
        let mut garbage = gzipped(b"abc");
        garbage.extend(b"xyz");
        assert_eq!(gunzip(&garbage, 100), Err(InflateRefusal::Corrupt));
        // Zeros after a member are padding, and end the data whatever follows them.
        let mut padded = gzipped(b"abc");
        padded.extend(b"\x00\x00xyz");
        assert_eq!(gunzip(&padded, 100), Ok(b"abc".to_vec()));
        // A header is refused by as many of its bytes as zlib reads at once.
        for (tail, refused) in [
            (&[0x1f][..], false),
            (&[0x1f, 0x00][..], true),
            (&[0x1f, 0x8b, 0x09][..], false),
            (&[0x1f, 0x8b, 0x09, 0x00][..], true),
            (&[0x1f, 0x8b, 0x08, 0xe0][..], true),
        ] {
            let mut two = gzipped(b"abc");
            two.extend(tail);
            assert_eq!(gunzip(&two, 100).is_err(), refused, "{tail:?}");
        }
        assert_eq!(gunzip(&one, 10), Err(InflateRefusal::TooLarge));
        // As many members as in a request or in telemetry.
        let member = gzipped(b"a");
        let most = gunzip(&member.repeat(MAX_GZIP_STREAMS), MAX_GZIP_STREAMS);
        assert_eq!(most.map(|read| read.len()), Ok(MAX_GZIP_STREAMS));
        let more = member.repeat(MAX_GZIP_STREAMS + 1);
        let refused = gunzip(&more, MAX_DECOMPRESSED_BYTES);
        assert_eq!(refused, Err(InflateRefusal::TooLarge));
    }

    #[test]
    fn what_is_not_text_is_not_read_and_says_so() {
        let parquet = classified("data.parquet", b"PAR1\x00\x01", false);
        assert_eq!(parquet.format, ContentFormat::Unsupported);
        assert_eq!(
            parquet.warnings,
            ["not scanned: Parquet is not supported yet"]
        );
        // A CSV whose first cell is "ORC" is text.
        assert_eq!(
            classified("x", b"ORC,1\n", false).format,
            ContentFormat::Text
        );
        let plain_zip = classified("archive.zip", b"PK\x03\x04rest", false);
        assert_eq!(
            plain_zip.warnings,
            ["not scanned: a ZIP archive is not supported yet"]
        );
        let key_store = classified("keys/app.p12", b"\x30\x82\x00\x01\x00", false);
        assert_eq!(key_store.format, ContentFormat::KeyFile);
        assert_eq!(key_store.records_with_sensitive, 1);
    }

    fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut archive: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, data, deflate) in entries {
            let local_offset = archive.len() as u32;
            let (method, payload): (u16, Vec<u8>) = if *deflate {
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                let _ = enc.write_all(data);
                (8, enc.finish().unwrap_or_default())
            } else {
                (0, data.to_vec())
            };
            let name_bytes = name.as_bytes();
            let comp_len = payload.len() as u32;
            let uncomp_len = data.len() as u32;

            // Local file header
            archive.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            archive.extend_from_slice(&20u16.to_le_bytes());
            archive.extend_from_slice(&0x0800u16.to_le_bytes());
            archive.extend_from_slice(&method.to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(&0u32.to_le_bytes());
            archive.extend_from_slice(&comp_len.to_le_bytes());
            archive.extend_from_slice(&uncomp_len.to_le_bytes());
            archive.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(name_bytes);
            archive.extend_from_slice(&payload);

            // Central directory header
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0x0800u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&comp_len.to_le_bytes());
            central.extend_from_slice(&uncomp_len.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = archive.len() as u32;
        let cd_size = central.len() as u32;
        let count = entries.len() as u16;
        archive.extend_from_slice(&central);
        // EOCD
        archive.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&cd_size.to_le_bytes());
        archive.extend_from_slice(&cd_offset.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive
    }

    #[test]
    fn docx_xlsx_and_pptx_are_classified_and_zip_bombs_are_refused() {
        let docx_bytes = build_zip(&[(
            "word/document.xml",
            br#"<w:document><w:body><w:p><w:r><w:t>Contact alice@acme-corp.io for payroll</w:t></w:r></w:p></w:body></w:document>"#,
            true,
        )]);
        let docx = classified("report.docx", &docx_bytes, false);
        assert_eq!(docx.format, ContentFormat::Word);
        assert!(docx
            .locations
            .iter()
            .flat_map(|loc| &loc.classifications)
            .any(|c| c.found.data_type_id == "email-address"));

        // Truncated DOCX without central directory still reads via local headers.
        let truncated_docx = &docx_bytes[..docx_bytes.len() - 30];
        let docx_cut = classified("report.docx", truncated_docx, true);
        assert_eq!(docx_cut.format, ContentFormat::Word);
        assert!(docx_cut
            .locations
            .iter()
            .flat_map(|loc| &loc.classifications)
            .any(|c| c.found.data_type_id == "email-address"));

        // XLSX with shared strings and workbook sheet name.
        let xlsx_bytes = build_zip(&[
            (
                "xl/workbook.xml",
                br#"<workbook><sheets><sheet name="Staff" r:id="rId1"/></sheets></workbook>"#,
                true,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
                true,
            ),
            (
                "xl/sharedStrings.xml",
                br#"<sst><si><t>email</t></si><si><t>bob@acme-corp.io</t></si><si><t>carol@acme-corp.io</t></si></sst>"#,
                true,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<worksheet><dimension ref="A1:A3"/><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="s"><v>1</v></c></row><row r="3"><c r="A3" t="s"><v>2</v></c></row></sheetData></worksheet>"#,
                true,
            ),
        ]);
        let xlsx = classified("staff.xlsx", &xlsx_bytes, false);
        assert_eq!(xlsx.format, ContentFormat::Excel);
        assert_eq!(xlsx.record_count, 2);
        assert!(xlsx
            .locations
            .iter()
            .any(|loc| loc.location == "Staff.email"));

        // PPTX with slide text.
        let pptx_bytes = build_zip(&[
            ("ppt/presentation.xml", b"<p:presentation/>", false),
            (
                "ppt/slides/slide1.xml",
                br#"<p:sld><a:p><a:r><a:t>Reach dave@acme-corp.io today</a:t></a:r></a:p></p:sld>"#,
                true,
            ),
        ]);
        let pptx = classified("deck.pptx", &pptx_bytes, false);
        assert_eq!(pptx.format, ContentFormat::PowerPoint);
        assert!(pptx
            .locations
            .iter()
            .flat_map(|loc| &loc.classifications)
            .any(|c| c.found.data_type_id == "email-address"));

        // Zip bomb: entry claiming an impossible deflate ratio (> 1032x).
        let mut bomb = build_zip(&[("word/document.xml", b"hello", true)]);
        // Patch central directory uncompressed size to 10_000_000 bytes (ratio >> 1032).
        if let Some(pos) = bomb
            .windows(4)
            .position(|w| w == 0x0201_4b50u32.to_le_bytes())
        {
            bomb[pos + 24..pos + 28].copy_from_slice(&10_000_000u32.to_le_bytes());
        }
        let refused = classified("bomb.docx", &bomb, false);
        assert_eq!(refused.format, ContentFormat::Unsupported);
        assert!(
            refused
                .warnings
                .iter()
                .any(|w| w.starts_with("not scanned: refused as a zip bomb")),
            "warnings: {:?}",
            refused.warnings
        );
    }

    #[test]
    fn text_is_decoded_as_node_decodes_it() {
        let decoded =
            |bytes: &[u8]| decode_text(bytes).map(|(text, is_cut)| (text.to_string(), is_cut));
        assert_eq!(decoded(b"\xef\xbb\xbfab"), Some(("ab".to_string(), false)));
        assert_eq!(
            decoded(b"\xff\xfea\x00b\x00"),
            Some(("ab".to_string(), false))
        );
        assert_eq!(
            decoded(b"\xfe\xff\x00a\x00b"),
            Some(("ab".to_string(), false))
        );
        assert_eq!(decoded(b"a\x00b"), None);
        assert_eq!(decoded(b"\xff\xff\xffabc"), None);
    }

    #[test]
    fn a_csvs_records_are_counted_and_its_columns_classified() {
        let csv = classified(
            "users.csv",
            b"name,email\nAnn,ann@acme.io\nBob,bob@acme.io\nCat,cat@acme.io\nDan",
            true,
        );
        assert_eq!(csv.format, ContentFormat::Csv);
        assert_eq!(csv.record_count, 3);
        assert_eq!(csv.records_with_sensitive, 3);
        let locations: Vec<&str> = csv
            .locations
            .iter()
            .map(|location| location.location.as_str())
            .collect();
        assert_eq!(locations, ["email"]);
    }

    #[test]
    fn content_format_display_and_scan_debug_cover_office_formats() {
        for (format, expected) in [
            (ContentFormat::Empty, "Empty"),
            (ContentFormat::Word, "DOCX"),
            (ContentFormat::Excel, "XLSX"),
            (ContentFormat::PowerPoint, "PPTX"),
            (ContentFormat::KeyFile, "Key file"),
            (ContentFormat::Unsupported, "Unsupported"),
        ] {
            assert_eq!(format.to_string(), expected);
        }
        let scanner = Scanner::new(crate::text_scanner::ScannerOptions::default());
        let scan = ContentScan::new(&scanner);
        assert!(format!("{scan:?}").contains("has_recognitions"));
        let sig = signature("Custom", &[0x01, 0x02]);
        assert_eq!(sig.format, "Custom");
        assert_eq!(sig.offset, 0);
        assert!(describe_zip_refusal(&ZipError {
            message: "corrupt".to_string(),
            is_zip_bomb: false,
        })
        .contains("could not be read"));
        assert!(describe_zip_refusal(&ZipError {
            message: "too big".to_string(),
            is_zip_bomb: true,
        })
        .contains("zip bomb"));

        // Gzip data inflating past MAX_DECOMPRESSED_BYTES sets is_truncated warning.
        let big = vec![b'a'; MAX_DECOMPRESSED_BYTES + 1024];
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let _ = std::io::Write::write_all(&mut enc, &big);
        if let Ok(gz) = enc.finish() {
            let result = classified("huge.txt.gz", &gz, false);
            assert!(result.warnings.iter().any(|w| w.contains("inflates past")));
        }

        // Zip bomb EOCD (> max_entries) with .docx extension returns Unsupported with refusal warning.
        let mut bomb_docx = vec![0x50, 0x4b, 0x03, 0x04];
        bomb_docx.extend_from_slice(&[0u8; 26]);
        bomb_docx.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        bomb_docx.extend_from_slice(&0u16.to_le_bytes());
        bomb_docx.extend_from_slice(&0u16.to_le_bytes());
        bomb_docx.extend_from_slice(&10_000u16.to_le_bytes());
        bomb_docx.extend_from_slice(&10_000u16.to_le_bytes());
        bomb_docx.extend_from_slice(&0u32.to_le_bytes());
        bomb_docx.extend_from_slice(&0u32.to_le_bytes());
        bomb_docx.extend_from_slice(&0u16.to_le_bytes());
        let bad_docx = classified("broken.docx", &bomb_docx, false);
        assert_eq!(bad_docx.format, ContentFormat::Unsupported);
        assert!(bad_docx.warnings.iter().any(|w| w.contains("zip bomb")));

        // Corrupt gzip payload (valid 10-byte gzip header + corrupt deflate bytes) returns Unsupported.
        let bad_gz = classified(
            "broken.txt.gz",
            &[
                0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff,
            ],
            false,
        );
        assert_eq!(bad_gz.format, ContentFormat::Unsupported);
        assert!(bad_gz.warnings.iter().any(|w| w.contains("gzip")));

        // NDJSON with trailing non-JSON sensitive leftover line counts leftover sensitive lines.
        let mixed_ndjson = classified(
            "events.ndjson",
            b"{\"name\":\"ok\"}\nplain text with ann@acme.io\n",
            false,
        );
        assert_eq!(mixed_ndjson.format, ContentFormat::JsonLines);
        assert!(mixed_ndjson.records_with_sensitive >= 1);
    }
}
