//! Bounded ZIP reader for Office documents (DOCX, XLSX, PPTX) — port of Node's
//! `DataSecurity/Content/ZipReader.ts`.
//!
//! Reads only the slice it is given (never past its end), falls back to walking local headers
//! when a truncated object lacks its central directory, enforces entry count / per-entry /
//! total-inflated / deflate-ratio / shared-offset zip-bomb limits, and inflates raw deflate
//! streams in bounded chunks via `flate2`.

use flate2::{Decompress, FlushDecompress, Status};
use std::collections::HashSet;
use std::fmt;

/// Limits enforced while reading a ZIP archive (`ZipLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipLimits {
    /// Maximum number of entries an archive may list.
    pub max_entries: usize,
    /// Maximum inflated bytes for a single entry.
    pub max_entry_bytes: usize,
    /// Maximum total inflated bytes across all entries read from this archive.
    pub max_total_bytes: usize,
}

/// Default ZIP reader limits (`DEFAULT_ZIP_LIMITS`).
pub const DEFAULT_ZIP_LIMITS: ZipLimits = ZipLimits {
    max_entries: 4096,
    max_entry_bytes: 8 * 1024 * 1024,
    max_total_bytes: 24 * 1024 * 1024,
};

/// Deflate's theoretical maximum expansion ratio (`MAX_DEFLATE_RATIO`).
const MAX_DEFLATE_RATIO: f64 = 1032.0;

const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;
const CENTRAL_HEADER_SIGNATURE: u32 = 0x0201_4b50;
const END_OF_CENTRAL_DIRECTORY_SIGNATURE: u32 = 0x0605_4b50;
const DATA_DESCRIPTOR_SIGNATURE: u32 = 0x0807_4b50;

const LOCAL_HEADER_LENGTH: usize = 30;
const CENTRAL_HEADER_LENGTH: usize = 46;
const END_OF_CENTRAL_DIRECTORY_LENGTH: usize = 22;
const MAX_COMMENT_LENGTH: usize = 65_535;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

const FLAG_ENCRYPTED: u16 = 0x1;
const FLAG_DATA_DESCRIPTOR: u16 = 0x8;
const FLAG_UTF8_NAME: u16 = 0x800;

const ZIP64_MARKER_32: u32 = 0xffff_ffff;
const ZIP64_MARKER_16: u16 = 0xffff;

const MAX_NAME_LENGTH: usize = 1024;
const NEXT_HEADER_SEARCH: usize = 32;

/// Error returned when opening or reading a ZIP entry (`ZipError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipError {
    /// Human-readable description of the refusal.
    pub message: String,
    /// Whether the archive was refused as a zip bomb.
    pub is_zip_bomb: bool,
}

impl ZipError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_zip_bomb: false,
        }
    }

    fn bomb(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_zip_bomb: true,
        }
    }
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ZipError {}

/// One entry listed in a ZIP archive (`ZipEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Entry path inside the archive.
    pub name: String,
    /// Compression method (`0` stored, `8` deflated).
    pub method: u16,
    /// General purpose bit flags.
    pub flags: u16,
    /// Declared compressed byte length, or `None` when deferred to a data descriptor.
    pub compressed_size: Option<usize>,
    /// Declared uncompressed byte length, or `None` when deferred to a data descriptor.
    pub uncompressed_size: Option<usize>,
    /// Byte offset of this entry's local file header.
    pub local_header_offset: usize,
}

/// Inflated bytes for one ZIP entry (`ZipEntryData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntryData {
    /// Entry payload bytes.
    pub data: Vec<u8>,
    /// True if truncated by size limits or by the end of the input slice.
    pub is_partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InflateErr {
    TooLarge,
    Corrupt,
}

struct InflateOutcome {
    output: Vec<u8>,
    consumed: usize,
}

/// Inflates raw deflate bytes up to `max_output` bytes.
///
/// If the stream produces more than `max_output` bytes, returns `Err(InflateErr::TooLarge)` if
/// `allow_prefix == false`, or stops at `max_output` bytes and returns the prefix if
/// `allow_prefix == true`.
fn inflate_raw_bounded(
    data: &[u8],
    max_output: usize,
    allow_prefix: bool,
) -> Result<InflateOutcome, InflateErr> {
    let cap = max_output.max(1);
    let mut decompressor = Decompress::new(false);
    let mut output: Vec<u8> = Vec::with_capacity(cap.min(64 * 1024));
    let mut scratch = [0u8; 16 * 1024];
    let mut in_pos = 0usize;

    loop {
        let before_in = decompressor.total_in();
        let before_out = decompressor.total_out();
        let remaining_space = if allow_prefix {
            cap.saturating_sub(output.len())
        } else {
            // Allow 1 probe byte past `cap` to detect overflow accurately.
            cap.saturating_add(1).saturating_sub(output.len())
        };
        if remaining_space == 0 {
            if allow_prefix {
                break;
            }
            return Err(InflateErr::TooLarge);
        }
        let chunk_len = scratch.len().min(remaining_space);
        let status = decompressor
            .decompress(
                data.get(in_pos..).unwrap_or(&[]),
                &mut scratch[..chunk_len],
                FlushDecompress::Sync,
            )
            .map_err(|_| InflateErr::Corrupt)?;

        let produced = (decompressor.total_out() - before_out) as usize;
        let consumed_now = (decompressor.total_in() - before_in) as usize;
        in_pos = in_pos.saturating_add(consumed_now);

        if produced > 0 {
            if !allow_prefix && output.len() + produced > cap {
                return Err(InflateErr::TooLarge);
            }
            let take = if allow_prefix {
                produced.min(cap.saturating_sub(output.len()))
            } else {
                produced
            };
            output.extend_from_slice(&scratch[..take]);
            if allow_prefix && output.len() >= cap {
                break;
            }
        }

        match status {
            Status::StreamEnd => break,
            Status::BufError => {
                if in_pos >= data.len() {
                    // Truncated stream: return whatever was inflated so far (matching Z_SYNC_FLUSH).
                    break;
                }
                if consumed_now == 0 && produced == 0 {
                    return Err(InflateErr::Corrupt);
                }
            }
            Status::Ok => {
                if in_pos >= data.len() && produced == 0 {
                    break;
                }
            }
        }
    }

    Ok(InflateOutcome {
        output,
        consumed: decompressor.total_in() as usize,
    })
}

/// Bounded in-memory reader for ZIP archives (`ZipReader`).
#[derive(Debug)]
pub struct ZipReader<'a> {
    bytes: &'a [u8],
    limits: ZipLimits,
    found: Vec<ZipEntry>,
    from_local_headers: bool,
    read_offsets: HashSet<usize>,
    inflated_total: usize,
}

impl<'a> ZipReader<'a> {
    /// Returns true if `bytes` begin with a ZIP local header or empty EOCD signature.
    pub fn is_zip(bytes: &[u8]) -> bool {
        bytes.len() >= 4
            && bytes[0] == 0x50
            && bytes[1] == 0x4b
            && ((bytes[2] == 0x03 && bytes[3] == 0x04) || (bytes[2] == 0x05 && bytes[3] == 0x06))
    }

    /// Opens a ZIP archive using default limits.
    pub fn open(bytes: &'a [u8]) -> Result<Self, ZipError> {
        Self::open_with_limits(bytes, DEFAULT_ZIP_LIMITS)
    }

    /// Opens a ZIP archive with explicit limits.
    pub fn open_with_limits(bytes: &'a [u8], limits: ZipLimits) -> Result<Self, ZipError> {
        if !Self::is_zip(bytes) {
            return Err(ZipError::new("The content is not a ZIP archive."));
        }
        let mut reader = Self {
            bytes,
            limits,
            found: Vec::new(),
            from_local_headers: false,
            read_offsets: HashSet::new(),
            inflated_total: 0,
        };
        if let Some(entries) = reader.read_central_directory()? {
            reader.found = entries;
            reader.from_local_headers = false;
        } else {
            reader.from_local_headers = true;
            reader.found = reader.walk_local_headers()?;
        }
        Ok(reader)
    }

    /// All discovered entries in the archive.
    pub fn entries(&self) -> &[ZipEntry] {
        &self.found
    }

    /// True if entries were discovered by walking local headers (missing/truncated central directory).
    pub fn is_truncated(&self) -> bool {
        self.from_local_headers
    }

    /// Finds an entry by exact name.
    pub fn find(&self, name: &str) -> Option<ZipEntry> {
        self.found.iter().find(|entry| entry.name == name).cloned()
    }

    /// Reads and inflates one entry within configured limits.
    pub fn read(&mut self, entry: &ZipEntry) -> Result<ZipEntryData, ZipError> {
        if (entry.flags & FLAG_ENCRYPTED) != 0 {
            return Err(ZipError::new(format!("{} is encrypted.", entry.name)));
        }
        if entry.method != METHOD_STORED && entry.method != METHOD_DEFLATED {
            return Err(ZipError::new(format!(
                "{} uses compression method {}, which is not supported.",
                entry.name, entry.method
            )));
        }
        if self.read_offsets.contains(&entry.local_header_offset) {
            return Err(ZipError::bomb(format!(
                "{} shares its data with another entry: the archive is a zip bomb.",
                entry.name
            )));
        }
        if let (Some(comp), Some(uncomp)) = (entry.compressed_size, entry.uncompressed_size) {
            if comp > 0 && uncomp > 0 {
                let ratio = (uncomp as f64) / (comp as f64);
                if ratio > MAX_DEFLATE_RATIO {
                    return Err(ZipError::bomb(format!(
                        "{} claims to inflate {} times its size, more than deflate can: the archive is a zip bomb.",
                        entry.name,
                        ratio.round() as u64
                    )));
                }
            }
        }

        let remaining = self
            .limits
            .max_total_bytes
            .saturating_sub(self.inflated_total);
        if remaining == 0 {
            return Ok(ZipEntryData {
                data: Vec::new(),
                is_partial: true,
            });
        }

        let data_start = self.data_start(entry)?;
        let declared_end = match entry.compressed_size {
            Some(comp) => data_start.saturating_add(comp),
            None => self.bytes.len(),
        };
        let end = declared_end.min(self.bytes.len());
        let compressed = self.bytes.get(data_start..end).unwrap_or(&[]);
        let cut_by_bytes = declared_end > self.bytes.len();
        let limit = self.limits.max_entry_bytes.min(remaining);

        self.read_offsets.insert(entry.local_header_offset);

        let (data, is_partial) = if entry.method == METHOD_STORED {
            let take = compressed.len().min(limit);
            (
                compressed[..take].to_vec(),
                cut_by_bytes || compressed.len() > limit,
            )
        } else {
            let declared_fits = entry
                .uncompressed_size
                .is_some_and(|uncomp| uncomp <= limit);
            let output_limit = match entry.uncompressed_size {
                Some(uncomp) if declared_fits => uncomp.max(1),
                _ => limit,
            };
            match inflate_raw_bounded(compressed, output_limit, false) {
                Ok(outcome) => {
                    let over_limit = !declared_fits
                        && entry.uncompressed_size.is_some_and(|uncomp| uncomp > limit);
                    (outcome.output, cut_by_bytes || over_limit)
                }
                Err(InflateErr::Corrupt) => {
                    return Err(ZipError::new(format!(
                        "{} could not be inflated.",
                        entry.name
                    )));
                }
                Err(InflateErr::TooLarge) => {
                    if declared_fits {
                        let declared = entry.uncompressed_size.unwrap_or(0);
                        return Err(ZipError::bomb(format!(
                            "{} inflates past the {declared} bytes it declares: the archive is a zip bomb.",
                            entry.name
                        )));
                    }
                    let prefix = inflate_raw_bounded(compressed, limit, true)
                        .map_err(|_| {
                            ZipError::new(format!("{} could not be inflated.", entry.name))
                        })?
                        .output;
                    (prefix, true)
                }
            }
        };

        self.inflated_total = self.inflated_total.saturating_add(data.len());
        Ok(ZipEntryData { data, is_partial })
    }

    /// Reads an entry by name and decodes it as UTF-8 (lossy), returning `None` if absent.
    pub fn read_text(&mut self, name: &str) -> Result<Option<(String, bool)>, ZipError> {
        let Some(entry) = self.find(name) else {
            return Ok(None);
        };
        let read = self.read(&entry)?;
        let text = String::from_utf8_lossy(&read.data).into_owned();
        Ok(Some((text, read.is_partial)))
    }

    fn read_u16(&self, offset: usize) -> Option<u16> {
        let slice = self.bytes.get(offset..offset.checked_add(2)?)?;
        Some(u16::from_le_bytes([slice[0], slice[1]]))
    }

    fn read_u32(&self, offset: usize) -> Option<u32> {
        let slice = self.bytes.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_name(&self, offset: usize, length: usize, flags: u16) -> String {
        let capped = length.min(MAX_NAME_LENGTH);
        let end = offset.saturating_add(capped).min(self.bytes.len());
        let raw = self.bytes.get(offset..end).unwrap_or(&[]);
        if (flags & FLAG_UTF8_NAME) != 0 {
            String::from_utf8_lossy(raw).into_owned()
        } else {
            raw.iter().map(|&b| char::from(b)).collect()
        }
    }

    fn data_start(&self, entry: &ZipEntry) -> Result<usize, ZipError> {
        let offset = entry.local_header_offset;
        if self.read_u32(offset) != Some(LOCAL_HEADER_SIGNATURE) {
            return Err(ZipError::new(format!(
                "{} has no local header.",
                entry.name
            )));
        }
        let Some(name_length) = self.read_u16(offset + 26) else {
            return Err(ZipError::new(format!(
                "{} has a cut local header.",
                entry.name
            )));
        };
        let Some(extra_length) = self.read_u16(offset + 28) else {
            return Err(ZipError::new(format!(
                "{} has a cut local header.",
                entry.name
            )));
        };
        Ok(offset
            .saturating_add(LOCAL_HEADER_LENGTH)
            .saturating_add(name_length as usize)
            .saturating_add(extra_length as usize)
            .min(self.bytes.len()))
    }

    fn find_end_of_central_directory(&self) -> Option<usize> {
        if self.bytes.len() < END_OF_CENTRAL_DIRECTORY_LENGTH {
            return None;
        }
        let last = self.bytes.len() - END_OF_CENTRAL_DIRECTORY_LENGTH;
        let first = last.saturating_sub(MAX_COMMENT_LENGTH);
        for offset in (first..=last).rev() {
            if self.bytes[offset] == 0x50
                && self.bytes[offset + 1] == 0x4b
                && self.bytes[offset + 2] == 0x05
                && self.bytes[offset + 3] == 0x06
                && self.read_u32(offset) == Some(END_OF_CENTRAL_DIRECTORY_SIGNATURE)
            {
                if let Some(comment_len) = self.read_u16(offset + 20) {
                    if offset
                        .saturating_add(END_OF_CENTRAL_DIRECTORY_LENGTH)
                        .saturating_add(comment_len as usize)
                        <= self.bytes.len()
                    {
                        return Some(offset);
                    }
                }
            }
        }
        None
    }

    fn read_central_directory(&self) -> Result<Option<Vec<ZipEntry>>, ZipError> {
        let Some(end) = self.find_end_of_central_directory() else {
            return Ok(None);
        };
        let (Some(total_entries), Some(directory_size), Some(directory_offset)) = (
            self.read_u16(end + 10),
            self.read_u32(end + 12),
            self.read_u32(end + 16),
        ) else {
            return Ok(None);
        };
        if total_entries == ZIP64_MARKER_16
            || directory_offset == ZIP64_MARKER_32
            || directory_size == ZIP64_MARKER_32
        {
            return Ok(None);
        }
        if (total_entries as usize) > self.limits.max_entries {
            return Err(ZipError::bomb(format!(
                "The archive lists {total_entries} entries, more than the {} a scan reads: it is refused as a zip bomb.",
                self.limits.max_entries
            )));
        }
        let dir_offset = directory_offset as usize;
        let dir_size = directory_size as usize;
        if dir_offset.saturating_add(dir_size) > end {
            return Ok(None);
        }
        let mut entries = Vec::with_capacity(total_entries as usize);
        let mut offset = dir_offset;
        for _ in 0..total_entries {
            if offset.saturating_add(CENTRAL_HEADER_LENGTH) > end
                || self.read_u32(offset) != Some(CENTRAL_HEADER_SIGNATURE)
            {
                return Ok(None);
            }
            let (
                Some(flags),
                Some(method),
                Some(compressed_size),
                Some(uncompressed_size),
                Some(name_length),
                Some(extra_length),
                Some(comment_length),
                Some(local_header_offset),
            ) = (
                self.read_u16(offset + 8),
                self.read_u16(offset + 10),
                self.read_u32(offset + 20),
                self.read_u32(offset + 24),
                self.read_u16(offset + 28),
                self.read_u16(offset + 30),
                self.read_u16(offset + 32),
                self.read_u32(offset + 42),
            )
            else {
                return Ok(None);
            };
            if compressed_size == ZIP64_MARKER_32
                || uncompressed_size == ZIP64_MARKER_32
                || local_header_offset == ZIP64_MARKER_32
            {
                return Ok(None);
            }
            entries.push(ZipEntry {
                name: self.read_name(offset + CENTRAL_HEADER_LENGTH, name_length as usize, flags),
                method,
                flags,
                compressed_size: Some(compressed_size as usize),
                uncompressed_size: Some(uncompressed_size as usize),
                local_header_offset: local_header_offset as usize,
            });
            offset = offset
                .saturating_add(CENTRAL_HEADER_LENGTH)
                .saturating_add(name_length as usize)
                .saturating_add(extra_length as usize)
                .saturating_add(comment_length as usize);
        }
        Ok(Some(entries))
    }

    fn find_next_local_header(&self, from: usize) -> Option<usize> {
        if self.bytes.len() < 4 || from > self.bytes.len() - 4 {
            return None;
        }
        let last = from
            .saturating_add(NEXT_HEADER_SEARCH)
            .min(self.bytes.len() - 4);
        for offset in from..=last {
            let sig = self.read_u32(offset);
            if sig == Some(LOCAL_HEADER_SIGNATURE) || sig == Some(CENTRAL_HEADER_SIGNATURE) {
                return Some(offset);
            }
        }
        None
    }

    fn walk_local_headers(&self) -> Result<Vec<ZipEntry>, ZipError> {
        let mut entries = Vec::new();
        let mut offset = 0usize;
        let mut walked_inflated_total = 0usize;
        while offset.saturating_add(LOCAL_HEADER_LENGTH) <= self.bytes.len()
            && self.read_u32(offset) == Some(LOCAL_HEADER_SIGNATURE)
        {
            if entries.len() >= self.limits.max_entries {
                return Err(ZipError::bomb(format!(
                    "The archive holds more than the {} entries a scan reads: it is refused as a zip bomb.",
                    self.limits.max_entries
                )));
            }
            let (
                Some(flags),
                Some(method),
                Some(raw_comp),
                Some(raw_uncomp),
                Some(name_length),
                Some(extra_length),
            ) = (
                self.read_u16(offset + 6),
                self.read_u16(offset + 8),
                self.read_u32(offset + 18),
                self.read_u32(offset + 22),
                self.read_u16(offset + 26),
                self.read_u16(offset + 28),
            )
            else {
                break;
            };
            let data_start = offset
                .saturating_add(LOCAL_HEADER_LENGTH)
                .saturating_add(name_length as usize)
                .saturating_add(extra_length as usize);
            if data_start > self.bytes.len() {
                break;
            }
            let size_in_descriptor = (flags & FLAG_DATA_DESCRIPTOR) != 0 && raw_comp == 0;
            let mut entry = ZipEntry {
                name: self.read_name(offset + LOCAL_HEADER_LENGTH, name_length as usize, flags),
                method,
                flags,
                compressed_size: (!size_in_descriptor).then_some(raw_comp as usize),
                uncompressed_size: (!size_in_descriptor).then_some(raw_uncomp as usize),
                local_header_offset: offset,
            };

            let data_end = if !size_in_descriptor {
                data_start.saturating_add(raw_comp as usize)
            } else if method == METHOD_DEFLATED && (flags & FLAG_ENCRYPTED) == 0 {
                let remaining = self
                    .limits
                    .max_total_bytes
                    .saturating_sub(walked_inflated_total);
                if remaining == 0 {
                    return Err(ZipError::bomb(format!(
                        "The archive inflates beyond the {} byte scan budget while indexing local headers: it is refused as a zip bomb.",
                        self.limits.max_total_bytes
                    )));
                }
                let entry_limit = self.limits.max_entry_bytes.min(remaining);
                let measured = match inflate_raw_bounded(
                    self.bytes.get(data_start..).unwrap_or(&[]),
                    entry_limit,
                    false,
                ) {
                    Ok(m) => m,
                    Err(InflateErr::TooLarge) if remaining <= self.limits.max_entry_bytes => {
                        return Err(ZipError::bomb(format!(
                            "The archive inflates beyond the {} byte scan budget while indexing local headers: it is refused as a zip bomb.",
                            self.limits.max_total_bytes
                        )));
                    }
                    Err(InflateErr::TooLarge) | Err(InflateErr::Corrupt) => {
                        entries.push(entry);
                        break;
                    }
                };
                if measured.consumed > 0 && !measured.output.is_empty() {
                    let ratio = (measured.output.len() as f64) / (measured.consumed as f64);
                    if ratio > MAX_DEFLATE_RATIO {
                        return Err(ZipError::bomb(format!(
                            "{} inflates {} times its size while indexing local headers, more than deflate can: the archive is a zip bomb.",
                            entry.name,
                            ratio.round() as u64
                        )));
                    }
                }
                walked_inflated_total = walked_inflated_total.saturating_add(measured.output.len());
                if walked_inflated_total > self.limits.max_total_bytes {
                    return Err(ZipError::bomb(format!(
                        "The archive inflates beyond the {} byte scan budget while indexing local headers: it is refused as a zip bomb.",
                        self.limits.max_total_bytes
                    )));
                }
                let end = data_start.saturating_add(measured.consumed);
                if end < self.bytes.len() {
                    entry.compressed_size = Some(measured.consumed);
                    entry.uncompressed_size = Some(measured.output.len());
                }
                end
            } else {
                entries.push(entry);
                break;
            };

            entries.push(entry);
            if data_end >= self.bytes.len() {
                break;
            }
            let mut next = data_end;
            if (flags & FLAG_DATA_DESCRIPTOR) != 0 {
                next = next.saturating_add(
                    if self.read_u32(data_end) == Some(DATA_DESCRIPTOR_SIGNATURE) {
                        16
                    } else {
                        12
                    },
                );
            }
            let Some(header) = self.find_next_local_header(data_end.max(next)) else {
                break;
            };
            if self.read_u32(header) != Some(LOCAL_HEADER_SIGNATURE) {
                break;
            }
            offset = header;
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    struct TestEntry<'a> {
        name: &'a str,
        data: &'a [u8],
        method: u16,
        flags: u16,
        declared_uncompressed: Option<u32>,
        override_local_offset: Option<u32>,
        data_descriptor: Option<bool>, // Some(true) = with signature, Some(false) = without
    }

    fn deflate_raw(input: &[u8]) -> Vec<u8> {
        let mut comp = Compress::new(Compression::default(), false);
        let mut out = vec![0u8; input.len().saturating_add(64).max(128)];
        let _ = comp.compress(input, &mut out, FlushCompress::Finish);
        out.truncate(comp.total_out() as usize);
        out
    }

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn build_zip(
        entries: &[TestEntry<'_>],
        include_eocd: bool,
        eocd_entries_override: Option<u16>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        let mut first_offset = 0u32;

        for (idx, item) in entries.iter().enumerate() {
            let local_offset = out.len() as u32;
            if idx == 0 {
                first_offset = local_offset;
            }
            let payload = if item.method == METHOD_DEFLATED {
                deflate_raw(item.data)
            } else {
                item.data.to_vec()
            };
            let comp_len = payload.len() as u32;
            let uncomp_len = item.declared_uncompressed.unwrap_or(item.data.len() as u32);
            let use_dd = item.data_descriptor.is_some();
            let flags = if use_dd {
                item.flags | FLAG_DATA_DESCRIPTOR
            } else {
                item.flags
            };
            let name_bytes = item.name.as_bytes();

            // Local file header (30 bytes + name)
            push_u32(&mut out, LOCAL_HEADER_SIGNATURE);
            push_u16(&mut out, 20);
            push_u16(&mut out, flags);
            push_u16(&mut out, item.method);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u32(&mut out, 0);
            push_u32(&mut out, if use_dd { 0 } else { comp_len });
            push_u32(&mut out, if use_dd { 0 } else { uncomp_len });
            push_u16(&mut out, name_bytes.len() as u16);
            push_u16(&mut out, 0);
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);
            if let Some(with_sig) = item.data_descriptor {
                if with_sig {
                    push_u32(&mut out, DATA_DESCRIPTOR_SIGNATURE);
                }
                push_u32(&mut out, 0);
                push_u32(&mut out, comp_len);
                push_u32(&mut out, uncomp_len);
            }

            // Central directory header (46 bytes + name)
            let cd_offset = item
                .override_local_offset
                .map(|v| if v == u32::MAX - 1 { first_offset } else { v })
                .unwrap_or(local_offset);
            push_u32(&mut cd, CENTRAL_HEADER_SIGNATURE);
            push_u16(&mut cd, 20);
            push_u16(&mut cd, 20);
            push_u16(&mut cd, flags);
            push_u16(&mut cd, item.method);
            push_u16(&mut cd, 0);
            push_u16(&mut cd, 0);
            push_u32(&mut cd, 0);
            push_u32(&mut cd, comp_len);
            push_u32(&mut cd, uncomp_len);
            push_u16(&mut cd, name_bytes.len() as u16);
            push_u16(&mut cd, 0);
            push_u16(&mut cd, 0);
            push_u16(&mut cd, 0);
            push_u16(&mut cd, 0);
            push_u32(&mut cd, 0);
            push_u32(&mut cd, cd_offset);
            cd.extend_from_slice(name_bytes);
        }

        if include_eocd {
            let cd_offset = out.len() as u32;
            let cd_size = cd.len() as u32;
            out.extend_from_slice(&cd);
            let count = eocd_entries_override.unwrap_or(entries.len() as u16);
            push_u32(&mut out, END_OF_CENTRAL_DIRECTORY_SIGNATURE);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, count);
            push_u16(&mut out, count);
            push_u32(&mut out, cd_size);
            push_u32(&mut out, cd_offset);
            push_u16(&mut out, 0);
        }
        out
    }

    #[test]
    fn rejects_non_zip_encrypted_unsupported_method_and_zip_bombs() {
        let non_zip = ZipReader::open(b"plain text");
        assert!(non_zip.is_err());
        if let Err(err) = non_zip {
            assert!(!err.is_zip_bomb);
            assert!(err.to_string().contains("not a ZIP"));
        }

        // Encrypted, unsupported compression method, shared-offset bomb, and fake ratio bomb.
        let bytes = build_zip(
            &[
                TestEntry {
                    name: "enc.txt",
                    data: b"secret",
                    method: METHOD_STORED,
                    flags: FLAG_ENCRYPTED | FLAG_UTF8_NAME,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: None,
                },
                TestEntry {
                    name: "lzma.txt",
                    data: b"abc",
                    method: 14,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: None,
                },
                TestEntry {
                    name: "orig.txt",
                    data: b"hello",
                    method: METHOD_STORED,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: None,
                },
                TestEntry {
                    name: "alias.txt",
                    data: b"hello",
                    method: METHOD_STORED,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: Some(u32::MAX - 1),
                    data_descriptor: None,
                },
                TestEntry {
                    name: "ratio.txt",
                    data: b"a",
                    method: METHOD_DEFLATED,
                    flags: 0,
                    declared_uncompressed: Some(100_000),
                    override_local_offset: None,
                    data_descriptor: None,
                },
            ],
            true,
            None,
        );
        let opened = ZipReader::open(&bytes);
        assert!(opened.is_ok());
        if let Ok(mut zip) = opened {
            assert!(!zip.is_truncated());
            assert!(zip.read_text("missing.txt").ok().flatten().is_none());
            assert!(zip.read_text("enc.txt").is_err());
            assert!(zip.read_text("lzma.txt").is_err());
            // Reading orig.txt succeeds; alias.txt points at entry 0 (already read once we read enc? no, orig is index 2).
            let orig = zip.read_text("orig.txt");
            assert_eq!(orig.ok().flatten(), Some(("hello".to_string(), false)));
            if let Some(entry) = zip.find("orig.txt") {
                let again = zip.read(&entry);
                assert!(again.is_err_and(|e| e.is_zip_bomb));
            }
            let ratio_err = zip.read_text("ratio.txt");
            assert!(ratio_err.is_err_and(|e| e.is_zip_bomb));
        }
    }

    #[test]
    fn enforces_total_entry_limits_corrupt_deflate_and_inflates_past_declared_bomb() {
        // Declared uncompressed size smaller than actual inflated payload => zip bomb.
        let payload = b"0123456789abcdef0123456789abcdef".repeat(10);
        let bomb_bytes = build_zip(
            &[TestEntry {
                name: "liar.txt",
                data: &payload,
                method: METHOD_DEFLATED,
                flags: FLAG_UTF8_NAME,
                declared_uncompressed: Some(10),
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            None,
        );
        if let Ok(mut zip) = ZipReader::open(&bomb_bytes) {
            assert!(zip.read_text("liar.txt").is_err_and(|e| e.is_zip_bomb));
        }

        // Entry larger than max_entry_bytes returns partial prefix; exhausting max_total_bytes
        // returns empty partial slice.
        let big_bytes = build_zip(
            &[
                TestEntry {
                    name: "big_deflated.txt",
                    data: &payload,
                    method: METHOD_DEFLATED,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: None,
                },
                TestEntry {
                    name: "second.txt",
                    data: b"more",
                    method: METHOD_STORED,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: None,
                },
            ],
            true,
            None,
        );
        let tight = ZipLimits {
            max_entries: 10,
            max_entry_bytes: 16,
            max_total_bytes: 16,
        };
        if let Ok(mut zip) = ZipReader::open_with_limits(&big_bytes, tight) {
            let first = zip.read_text("big_deflated.txt");
            assert!(first.is_ok());
            if let Ok(Some((text, partial))) = first {
                assert_eq!(text.len(), 16);
                assert!(partial);
            }
            let second = zip.read_text("second.txt");
            assert_eq!(second.ok().flatten(), Some((String::new(), true)));
        }

        // Corrupt deflate stream returns non-bomb ZipError.
        let mut corrupt = build_zip(
            &[TestEntry {
                name: "corrupt.txt",
                data: b"hello world hello world",
                method: METHOD_DEFLATED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            None,
        );
        let payload_pos = LOCAL_HEADER_LENGTH + "corrupt.txt".len();
        if let Some(byte) = corrupt.get_mut(payload_pos) {
            *byte = 0xff;
        }
        if let Some(byte) = corrupt.get_mut(payload_pos + 1) {
            *byte = 0xff;
        }
        if let Ok(mut zip) = ZipReader::open(&corrupt) {
            assert!(zip.read_text("corrupt.txt").is_err_and(|e| !e.is_zip_bomb));
        }

        // Too many entries in EOCD => zip bomb.
        let too_many = build_zip(
            &[TestEntry {
                name: "a.txt",
                data: b"a",
                method: METHOD_STORED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            Some(50),
        );
        let max_one = ZipLimits {
            max_entries: 1,
            ..DEFAULT_ZIP_LIMITS
        };
        assert!(ZipReader::open_with_limits(&too_many, max_one).is_err_and(|e| e.is_zip_bomb));
    }

    #[test]
    fn walks_local_headers_on_truncated_zip_data_descriptors_and_zip64_fallback(
    ) -> Result<(), ZipError> {
        // Truncated ZIP (no EOCD) with data descriptors (both with and without signature) and a
        // stored entry after them.
        let truncated = build_zip(
            &[
                TestEntry {
                    name: "dd_sig.txt",
                    data: b"first deflated entry",
                    method: METHOD_DEFLATED,
                    flags: FLAG_UTF8_NAME,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: Some(true),
                },
                TestEntry {
                    name: "dd_nosig.txt",
                    data: b"second deflated entry",
                    method: METHOD_DEFLATED,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: Some(false),
                },
                TestEntry {
                    name: "tail.txt",
                    data: b"tail stored",
                    method: METHOD_STORED,
                    flags: 0,
                    declared_uncompressed: None,
                    override_local_offset: None,
                    data_descriptor: None,
                },
            ],
            false,
            None,
        );
        let mut zip = ZipReader::open(&truncated)?;
        assert!(zip.is_truncated());
        assert_eq!(zip.entries().len(), 3);
        assert_eq!(
            zip.read_text("dd_sig.txt")?,
            Some(("first deflated entry".to_string(), false))
        );
        assert_eq!(
            zip.read_text("dd_nosig.txt")?,
            Some(("second deflated entry".to_string(), false))
        );
        assert_eq!(
            zip.read_text("tail.txt")?,
            Some(("tail stored".to_string(), false))
        );

        // Local-header walk enforces max_entries bomb limit.
        let max_two = ZipLimits {
            max_entries: 2,
            ..DEFAULT_ZIP_LIMITS
        };
        assert!(ZipReader::open_with_limits(&truncated, max_two).is_err_and(|e| e.is_zip_bomb));

        // ZIP64 EOCD marker falls back cleanly to local-header walk.
        let zip64 = build_zip(
            &[TestEntry {
                name: "only.txt",
                data: b"zip64 fallback",
                method: METHOD_STORED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            Some(ZIP64_MARKER_16),
        );
        let mut zip = ZipReader::open(&zip64)?;
        assert!(zip.is_truncated());
        assert_eq!(
            zip.read_text("only.txt")?,
            Some(("zip64 fallback".to_string(), false))
        );

        // Bad local_header_offset in CD fails cleanly in data_start.
        let bad_off = build_zip(
            &[TestEntry {
                name: "missing_lh.txt",
                data: b"hi",
                method: METHOD_STORED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: Some(9999),
                data_descriptor: None,
            }],
            true,
            None,
        );
        let mut zip = ZipReader::open(&bad_off)?;
        assert!(zip.read_text("missing_lh.txt").is_err());

        // Truncated deflate stream + prefix inflation + cut local header + corrupt CD cases.
        let big_payload = b"hello world repeat ".repeat(200);
        let deflated = deflate_raw(&big_payload);
        assert!(inflate_raw_bounded(&deflated[..deflated.len() / 2], 4096, false).is_ok());
        assert!(inflate_raw_bounded(&deflated, 32, true).is_ok_and(|o| o.output.len() == 32));
        assert!(matches!(
            inflate_raw_bounded(&deflated, 16, false),
            Err(InflateErr::TooLarge)
        ));
        assert!(matches!(
            inflate_raw_bounded(&deflated, 0, true),
            Ok(o) if o.output.len() == 1
        ));

        // Deflated entry whose declared uncompressed_size exceeds limit falls back to prefix read.
        let big_zip = build_zip(
            &[TestEntry {
                name: "big.txt",
                data: &big_payload,
                method: METHOD_DEFLATED,
                flags: 0,
                declared_uncompressed: u32::try_from(big_payload.len()).ok(),
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            None,
        );
        let small_limits = ZipLimits {
            max_entry_bytes: 64,
            max_total_bytes: 256,
            ..DEFAULT_ZIP_LIMITS
        };
        let mut zip = ZipReader::open_with_limits(&big_zip, small_limits)?;
        assert!(zip
            .read_text("big.txt")?
            .is_some_and(|(t, partial)| t.len() == 64 && partial));

        // Local-header walk with data descriptor on STORED entry and on corrupt DEFLATED entry.
        let mut stored_dd = Vec::new();
        stored_dd.extend_from_slice(&LOCAL_HEADER_SIGNATURE.to_le_bytes());
        stored_dd.extend_from_slice(&20u16.to_le_bytes());
        stored_dd.extend_from_slice(&FLAG_DATA_DESCRIPTOR.to_le_bytes());
        stored_dd.extend_from_slice(&METHOD_STORED.to_le_bytes());
        stored_dd.extend_from_slice(&0u32.to_le_bytes());
        stored_dd.extend_from_slice(&0u32.to_le_bytes());
        stored_dd.extend_from_slice(&0u32.to_le_bytes());
        stored_dd.extend_from_slice(&0u32.to_le_bytes());
        stored_dd.extend_from_slice(&3u16.to_le_bytes());
        stored_dd.extend_from_slice(&0u16.to_le_bytes());
        stored_dd.extend_from_slice(b"a.t");
        stored_dd.extend_from_slice(b"raw");
        let mut zip = ZipReader::open(&stored_dd)?;
        assert_eq!(zip.entries().len(), 1);
        assert!(zip.read_text("a.t")?.is_some());

        // Corrupt deflate under data descriptor pushes entry and stops walk cleanly.
        let mut corrupt_dd = stored_dd.clone();
        corrupt_dd[8..10].copy_from_slice(&METHOD_DEFLATED.to_le_bytes());
        corrupt_dd[33..36].copy_from_slice(&[0xff, 0xff, 0xff]);
        assert!(ZipReader::open(&corrupt_dd).is_ok());

        // Cut local header (data_start > len) and bad CD signature fall back cleanly.
        let mut cut_lh = stored_dd[..30].to_vec();
        cut_lh[26..28].copy_from_slice(&100u16.to_le_bytes());
        assert!(ZipReader::open(&cut_lh)?.entries().is_empty());
        assert_eq!(
            ZipReader::open(&[0x50, 0x4b, 0x03, 0x04])?.find_next_local_header(10),
            None
        );

        // Cut local headers inside data_start (missing name_length and missing extra_length).
        let cut_name_lh = [
            0x50u8, 0x4b, 0x03, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0,
        ];
        let cut_extra_lh = [
            0x50u8, 0x4b, 0x03, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0,
        ];
        let dummy_entry = ZipEntry {
            name: "x".to_string(),
            method: METHOD_STORED,
            flags: 0,
            compressed_size: Some(0),
            uncompressed_size: Some(0),
            local_header_offset: 0,
        };
        assert!(ZipReader::open(&cut_name_lh)?
            .data_start(&dummy_entry)
            .is_err());
        assert!(ZipReader::open(&cut_extra_lh)?
            .data_start(&dummy_entry)
            .is_err());

        // Corrupt central directories (dir past EOCD, bad CD signature, ZIP64 CD entry) fall back to local headers.
        let mut cd_oob = build_zip(
            &[TestEntry {
                name: "ok.txt",
                data: b"ok",
                method: METHOD_STORED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            None,
        );
        let eocd = cd_oob.len() - END_OF_CENTRAL_DIRECTORY_LENGTH;
        cd_oob[eocd + 12..eocd + 16].copy_from_slice(&9999u32.to_le_bytes());
        assert!(ZipReader::open(&cd_oob)?.is_truncated());

        let mut cd_bad_sig = build_zip(
            &[TestEntry {
                name: "ok.txt",
                data: b"ok",
                method: METHOD_STORED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            None,
        );
        let eocd2 = cd_bad_sig.len() - END_OF_CENTRAL_DIRECTORY_LENGTH;
        let cd_off = u32::from_le_bytes([
            cd_bad_sig[eocd2 + 16],
            cd_bad_sig[eocd2 + 17],
            cd_bad_sig[eocd2 + 18],
            cd_bad_sig[eocd2 + 19],
        ]) as usize;
        cd_bad_sig[cd_off] = 0x00;
        assert!(ZipReader::open(&cd_bad_sig)?.is_truncated());

        let mut cd_zip64_entry = build_zip(
            &[TestEntry {
                name: "ok.txt",
                data: b"ok",
                method: METHOD_STORED,
                flags: 0,
                declared_uncompressed: None,
                override_local_offset: None,
                data_descriptor: None,
            }],
            true,
            None,
        );
        let eocd3 = cd_zip64_entry.len() - END_OF_CENTRAL_DIRECTORY_LENGTH;
        let cd_off3 = u32::from_le_bytes([
            cd_zip64_entry[eocd3 + 16],
            cd_zip64_entry[eocd3 + 17],
            cd_zip64_entry[eocd3 + 18],
            cd_zip64_entry[eocd3 + 19],
        ]) as usize;
        cd_zip64_entry[cd_off3 + 20..cd_off3 + 24].copy_from_slice(&ZIP64_MARKER_32.to_le_bytes());
        assert!(ZipReader::open(&cd_zip64_entry)?.is_truncated());
        Ok(())
    }

    #[test]
    fn truncated_data_descriptor_walk_stops_cumulative_zip_bomb() {
        // Build a truncated (no central directory) archive with 30 deflated entries using data
        // descriptors (flag bit 3), each inflating to 4096 zero bytes from a tiny compressed stream.
        // With max_total_bytes = 20_000, walking local headers must stop as a bomb instead of
        // inflating all 30 * 4096 = 122_880 bytes.
        let payload = vec![0u8; 4096];
        let mut entries_storage = Vec::new();
        for i in 0..30 {
            entries_storage.push((format!("f{i}.txt"), payload.clone()));
        }
        let test_entries: Vec<TestEntry<'_>> = entries_storage
            .iter()
            .map(|(name, data)| TestEntry {
                name: name.as_str(),
                data: data.as_slice(),
                method: METHOD_DEFLATED,
                flags: FLAG_DATA_DESCRIPTOR,
                declared_uncompressed: Some(0),
                override_local_offset: None,
                data_descriptor: Some(true),
            })
            .collect();
        let bytes = build_zip(&test_entries, false, None);
        let limits = ZipLimits {
            max_entries: 100,
            max_entry_bytes: 8 * 1024,
            max_total_bytes: 20_000,
        };
        let err = ZipReader::open_with_limits(&bytes, limits);
        assert!(err.is_err());
        if let Err(err) = err {
            assert!(err.is_zip_bomb, "expected bomb error, got: {err}");
        }
    }
}
