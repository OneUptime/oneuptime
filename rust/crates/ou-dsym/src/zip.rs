//! Untrusted ZIP/ZIP64 archive reader matching Node's `ZipArchive.ts` (#9922, #13881).
//!
//! Teams ship dSYMs zipped (Xcode archive dSYMs folder, App Store Connect's
//! "Download dSYMs", CI artifacts). This reads the central directory (including
//! ZIP64) and inflates each requested entry lazily, bounding both per-entry and
//! total uncompressed bytes against zip bombs.

use flate2::read::DeflateDecoder;
use flate2::Crc;
use std::borrow::Cow;
use std::cell::Cell;
use std::io::Read;

/// Default maximum uncompressed bytes for one zip entry (CLI default: 512 MiB).
pub const DEFAULT_MAX_ZIP_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// Default maximum total uncompressed bytes across all reads of one zip archive (CLI default: 2 GiB).
pub const DEFAULT_MAX_ZIP_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum uncompressed bytes for a single zip entry uploaded to the server
/// (`DSYM_UPLOAD_ZIP_LIMITS.maxEntryBytes` = 256 MiB).
pub const DSYM_UPLOAD_MAX_ZIP_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum total uncompressed bytes across all read entries of one uploaded zip
/// (`DSYM_UPLOAD_ZIP_LIMITS.maxTotalBytes` = 512 MiB).
pub const DSYM_UPLOAD_MAX_ZIP_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum number of entries a zip archive may list.
pub const MAX_ZIP_ENTRIES: u64 = 1_000_000;

/// Server-side zip decompression limits for `POST /dsyms/v1/upload`.
pub const DSYM_UPLOAD_ZIP_LIMITS: ZipLimits = ZipLimits {
    max_entry_bytes: DSYM_UPLOAD_MAX_ZIP_ENTRY_BYTES,
    max_total_bytes: DSYM_UPLOAD_MAX_ZIP_TOTAL_BYTES,
};

const END_SIGNATURE: u32 = 0x0605_4b50;
const END_LENGTH: usize = 22;
const MAX_COMMENT_LENGTH: usize = 65_535;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const ZIP64_LOCATOR_LENGTH: u64 = 20;
const ZIP64_END_SIGNATURE: u32 = 0x0606_4b50;
const ZIP64_END_LENGTH: u64 = 56;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const CENTRAL_LENGTH: u64 = 46;
const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const LOCAL_LENGTH: u64 = 30;
const ZIP64_EXTRA_FIELD: u16 = 0x0001;
const ZIP64_MARKER: u64 = 0xffff_ffff;

const FLAG_ENCRYPTED: u16 = 0x0001;
const FLAG_UTF8_NAME: u16 = 0x0800;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

/// Uncompressed byte ceilings enforced while reading a zip archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipLimits {
    /// Maximum uncompressed bytes for one zip entry.
    pub max_entry_bytes: u64,
    /// Maximum total uncompressed bytes across all entries read from one archive.
    pub max_total_bytes: u64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entry_bytes: DEFAULT_MAX_ZIP_ENTRY_BYTES,
            max_total_bytes: DEFAULT_MAX_ZIP_TOTAL_BYTES,
        }
    }
}

/// A file entry listed in a zip archive's central directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Path in the archive (e.g. `MyApp.app.dSYM/Contents/Resources/DWARF/MyApp`).
    pub name: String,
    /// Declared uncompressed byte length.
    pub uncompressed_size: u64,
    flags: u16,
    method: u16,
    crc: u32,
    compressed_size: u64,
    local_header_offset: u64,
}

/// Parsed zip central directory whose entries can be read and verified on demand.
#[derive(Debug)]
pub struct ZipArchive<'a> {
    bytes: &'a [u8],
    limits: ZipLimits,
    total_bytes: Cell<u64>,
    /// Non-directory entries in central-directory order.
    pub entries: Vec<ZipEntry>,
}

struct Sizes {
    uncompressed_size: u64,
    compressed_size: u64,
    local_header_offset: u64,
}

fn corrupt(what: &str) -> String {
    format!("This zip file is corrupt: {what}.")
}

fn js_number(value: u64) -> String {
    (value as f64).to_string()
}

fn le_bytes<const N: usize>(bytes: &[u8], offset: u64) -> [u8; N] {
    usize::try_from(offset)
        .ok()
        .and_then(|at| bytes.get(at..))
        .and_then(|rest| rest.get(..N))
        .and_then(|word| word.try_into().ok())
        .unwrap_or([0; N])
}

fn u16_at(bytes: &[u8], offset: u64) -> u16 {
    u16::from_le_bytes(le_bytes(bytes, offset))
}

fn u32_at(bytes: &[u8], offset: u64) -> u32 {
    u32::from_le_bytes(le_bytes(bytes, offset))
}

fn u64_at(bytes: &[u8], offset: u64) -> u64 {
    u64::from_le_bytes(le_bytes(bytes, offset))
}

fn span(bytes: &[u8], start: u64, end: u64) -> &[u8] {
    usize::try_from(start)
        .ok()
        .zip(usize::try_from(end).ok())
        .and_then(|(start, end)| bytes.get(start..end))
        .unwrap_or_default()
}

fn byte_len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// Parses a zip archive's central directory without inflating any entries.
pub fn read_zip_entries(bytes: &[u8], limits: ZipLimits) -> Result<ZipArchive<'_>, String> {
    let Some(end) = find_end_of_central_directory(bytes) else {
        return Err("This file is not a zip file.".to_string());
    };
    let mut entry_count = u64::from(u16_at(bytes, end + 10));
    let mut directory_size = u64::from(u32_at(bytes, end + 12));
    let mut directory_offset = u64::from(u32_at(bytes, end + 16));
    let mut directory_limit = end;

    let zip64_locator = end
        .checked_sub(ZIP64_LOCATOR_LENGTH)
        .filter(|&locator| u32_at(bytes, locator) == ZIP64_LOCATOR_SIGNATURE);
    if let Some(locator) = zip64_locator {
        let zip64_end = u64_at(bytes, locator + 8);
        if zip64_end.saturating_add(ZIP64_END_LENGTH) > locator
            || u32_at(bytes, zip64_end) != ZIP64_END_SIGNATURE
        {
            return Err(corrupt(
                "its ZIP64 end of central directory record is missing",
            ));
        }
        entry_count = u64_at(bytes, zip64_end + 32);
        directory_size = u64_at(bytes, zip64_end + 40);
        directory_offset = u64_at(bytes, zip64_end + 48);
        directory_limit = zip64_end;
    }

    if entry_count > MAX_ZIP_ENTRIES {
        return Err(format!(
            "This zip file lists {} entries, more than the {MAX_ZIP_ENTRIES} OneUptime reads.",
            js_number(entry_count)
        ));
    }
    if u128::from(directory_offset) + u128::from(directory_size) > u128::from(directory_limit) {
        return Err(corrupt(
            "its central directory runs past where it should end",
        ));
    }

    let directory_end = directory_offset + directory_size;
    let mut entries = Vec::new();
    let mut offset = directory_offset;
    for index in 0..entry_count {
        let header = offset;
        let place = format!("entry {} of its {entry_count}", index + 1);
        if header + CENTRAL_LENGTH > directory_end || u32_at(bytes, header) != CENTRAL_SIGNATURE {
            return Err(corrupt(&format!(
                "{place} is missing from its central directory"
            )));
        }
        let flags = u16_at(bytes, header + 8);
        let name_start = header + CENTRAL_LENGTH;
        let extra_start = name_start + u64::from(u16_at(bytes, header + 28));
        let extra_end = extra_start + u64::from(u16_at(bytes, header + 30));
        offset = extra_end + u64::from(u16_at(bytes, header + 32));
        if offset > directory_end {
            return Err(corrupt(&format!(
                "{place} runs past the end of its central directory"
            )));
        }
        let name = decode_name(span(bytes, name_start, extra_start), flags);
        let Some(sizes) = read_sizes(bytes, header, extra_start, extra_end) else {
            return Err(corrupt(&format!(
                "{name} is missing the ZIP64 sizes its entry needs"
            )));
        };
        if name.ends_with('/') {
            continue;
        }
        entries.push(ZipEntry {
            name,
            uncompressed_size: sizes.uncompressed_size,
            flags,
            method: u16_at(bytes, header + 10),
            crc: u32_at(bytes, header + 16),
            compressed_size: sizes.compressed_size,
            local_header_offset: sizes.local_header_offset,
        });
    }

    Ok(ZipArchive {
        bytes,
        limits,
        total_bytes: Cell::new(0),
        entries,
    })
}

fn find_end_of_central_directory(bytes: &[u8]) -> Option<u64> {
    let last = bytes.len().checked_sub(END_LENGTH)?;
    let first = last.saturating_sub(MAX_COMMENT_LENGTH);
    let mut fitting = None;
    for offset in (first..=last).rev() {
        let at = offset as u64;
        if u32_at(bytes, at) != END_SIGNATURE {
            continue;
        }
        let comment_end = offset + END_LENGTH + usize::from(u16_at(bytes, at + 20));
        if comment_end == bytes.len() {
            return Some(at);
        }
        if comment_end < bytes.len() && fitting.is_none() {
            fitting = Some(at);
        }
    }
    fitting
}

fn decode_name(name: &[u8], flags: u16) -> String {
    if flags & FLAG_UTF8_NAME != 0 || std::str::from_utf8(name).is_ok() {
        return String::from_utf8_lossy(name).into_owned();
    }
    name.iter().copied().map(char::from).collect()
}

fn read_sizes(bytes: &[u8], header: u64, extra_start: u64, extra_end: u64) -> Option<Sizes> {
    let mut sizes = Sizes {
        compressed_size: u64::from(u32_at(bytes, header + 20)),
        uncompressed_size: u64::from(u32_at(bytes, header + 24)),
        local_header_offset: u64::from(u32_at(bytes, header + 42)),
    };
    let needs_uncompressed = sizes.uncompressed_size == ZIP64_MARKER;
    let needs_compressed = sizes.compressed_size == ZIP64_MARKER;
    let needs_offset = sizes.local_header_offset == ZIP64_MARKER;
    if !needs_uncompressed && !needs_compressed && !needs_offset {
        return Some(sizes);
    }

    let mut field = extra_start;
    while field + 4 <= extra_end {
        let id = u16_at(bytes, field);
        let field_end = field + 4 + u64::from(u16_at(bytes, field + 2));
        if field_end > extra_end {
            return None;
        }
        if id == ZIP64_EXTRA_FIELD {
            let mut value = field + 4;
            for (needed, size) in [
                (needs_uncompressed, &mut sizes.uncompressed_size),
                (needs_compressed, &mut sizes.compressed_size),
                (needs_offset, &mut sizes.local_header_offset),
            ] {
                if needed {
                    if value + 8 > field_end {
                        return None;
                    }
                    *size = u64_at(bytes, value);
                    value += 8;
                }
            }
            return Some(sizes);
        }
        field = field_end;
    }
    None
}

impl<'a> ZipArchive<'a> {
    /// Reads and verifies `entry`, enforcing entry/total byte limits and CRC32.
    pub fn read(&self, entry: &ZipEntry) -> Result<Cow<'a, [u8]>, String> {
        let name = &entry.name;
        let limits = self.limits;
        if entry.flags & FLAG_ENCRYPTED != 0 {
            return Err(format!(
                "{name} is encrypted; OneUptime reads only zip files without a password."
            ));
        }
        if entry.method != METHOD_STORED && entry.method != METHOD_DEFLATED {
            return Err(format!(
                "{name} is compressed with method {}; OneUptime reads only stored and deflated zip entries.",
                entry.method
            ));
        }
        if entry.uncompressed_size > limits.max_entry_bytes {
            return Err(format!(
                "{name} is {} bytes uncompressed, more than the {} OneUptime reads from one zip entry.",
                js_number(entry.uncompressed_size),
                js_number(limits.max_entry_bytes)
            ));
        }
        if u128::from(self.total_bytes.get()) + u128::from(entry.uncompressed_size)
            > u128::from(limits.max_total_bytes)
        {
            return Err(format!(
                "{name} would take this zip file past {} bytes uncompressed, more than OneUptime reads from one zip file.",
                js_number(limits.max_total_bytes)
            ));
        }

        let bytes = self.bytes;
        let header = entry.local_header_offset;
        if header.saturating_add(LOCAL_LENGTH) > byte_len(bytes)
            || u32_at(bytes, header) != LOCAL_SIGNATURE
        {
            return Err(corrupt(&format!("{name} has no local header")));
        }
        let data_start = header
            + LOCAL_LENGTH
            + u64::from(u16_at(bytes, header + 26))
            + u64::from(u16_at(bytes, header + 28));
        if data_start.saturating_add(entry.compressed_size) > byte_len(bytes) {
            return Err(format!(
                "This zip file is truncated: {name} runs past the end of the file."
            ));
        }
        let compressed = span(bytes, data_start, data_start + entry.compressed_size);

        let data = if entry.method == METHOD_STORED {
            if entry.compressed_size != entry.uncompressed_size {
                return Err(corrupt(&format!(
                    "{name} is stored as {} bytes but says it holds {}",
                    js_number(entry.compressed_size),
                    js_number(entry.uncompressed_size)
                )));
            }
            Cow::Borrowed(compressed)
        } else {
            Cow::Owned(inflate(compressed, name, entry.uncompressed_size)?)
        };

        let mut crc = Crc::new();
        crc.update(&data);
        if crc.sum() != entry.crc {
            return Err(corrupt(&format!(
                "{name}'s checksum does not match its bytes"
            )));
        }
        self.total_bytes
            .set(self.total_bytes.get() + byte_len(&data));
        Ok(data)
    }
}

fn inflate(compressed: &[u8], name: &str, size: u64) -> Result<Vec<u8>, String> {
    // Stream deflation bounded to `size + 1` bytes so heap allocation grows only
    // with actual inflated bytes instead of pre-allocating untrusted central-directory
    // `uncompressed_size` headers (up to 256–512 MiB per request, #16415).
    let mut data = Vec::new();
    let max_read = size.saturating_add(1);
    let mut decoder = DeflateDecoder::new(compressed).take(max_read);
    decoder
        .read_to_end(&mut data)
        .map_err(|_| corrupt(&format!("{name} cannot be inflated")))?;
    let produced = byte_len(&data);
    if produced > size {
        return Err(format!(
            "{name} inflates past the {} bytes it says it holds: the zip file is corrupt or a zip bomb.",
            js_number(size)
        ));
    }
    if produced != size {
        return Err(corrupt(&format!(
            "{name} inflates to {produced} bytes, not the {} it says it holds",
            js_number(size)
        )));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::io::Write;

    /// Builds a minimal single-entry ZIP archive with arbitrary declared
    /// `uncompressed_size` and raw `compressed` bytes (for regression testing
    /// header-vs-payload mismatches and OOM pre-allocation bombs).
    fn craft_single_entry_zip(
        name: &str,
        declared_uncompressed_size: u32,
        compressed: &[u8],
        crc: u32,
    ) -> Vec<u8> {
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
        let comp_len = u32::try_from(compressed.len()).unwrap_or(0);

        let mut buf = Vec::new();
        // Local file header (30 bytes + name + compressed data)
        buf.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&METHOD_DEFLATED.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&comp_len.to_le_bytes());
        buf.extend_from_slice(&declared_uncompressed_size.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(compressed);

        let cd_offset = u32::try_from(buf.len()).unwrap_or(0);
        // Central directory header (46 bytes + name)
        buf.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes()); // version made by
        buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&METHOD_DEFLATED.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&comp_len.to_le_bytes());
        buf.extend_from_slice(&declared_uncompressed_size.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
        buf.extend_from_slice(&0u16.to_le_bytes()); // disk start
        buf.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        buf.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        buf.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        buf.extend_from_slice(name_bytes);

        let cd_size = u32::try_from(buf.len()).unwrap_or(0) - cd_offset;
        // End of central directory record (22 bytes)
        buf.extend_from_slice(&END_SIGNATURE.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // disk num
        buf.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
        buf.extend_from_slice(&1u16.to_le_bytes()); // entries on disk
        buf.extend_from_slice(&1u16.to_le_bytes()); // total entries
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
        buf
    }

    fn deflate_bytes(plain: &[u8]) -> Result<Vec<u8>, std::io::Error> {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(plain)?;
        enc.finish()
    }

    /// Regression test for #16415 (`R2-T6-06`): a tiny crafted ZIP declaring
    /// `uncompressed_size = 256 MiB` with 4 bytes of truncated deflate payload
    /// MUST reject immediately via streaming inflation without pre-allocating 256 MiB.
    #[test]
    fn streaming_inflate_rejects_huge_declared_size_without_preallocation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Crafted 256 MiB header + 4 bytes of invalid/truncated deflate data.
        let fake_256_mib = u32::try_from(DSYM_UPLOAD_MAX_ZIP_ENTRY_BYTES)?;
        let crafted =
            craft_single_entry_zip("bomb.bin", fake_256_mib, &[0x01, 0x02, 0x03, 0x04], 0);
        assert!(crafted.len() < 256);
        let archive = read_zip_entries(&crafted, DSYM_UPLOAD_ZIP_LIMITS)?;
        let err = archive
            .read(&archive.entries[0])
            .err()
            .ok_or("expected invalid deflate rejection")?;
        assert!(err.contains("cannot be inflated"), "{err}");

        // 2. Zip bomb inflating past declared size stops at `size + 1` bytes.
        let compressed_big = deflate_bytes(&vec![b'A'; 4096])?;
        let bomb_zip = craft_single_entry_zip("overrun.bin", 16, &compressed_big, 0);
        let bomb_archive = read_zip_entries(&bomb_zip, DSYM_UPLOAD_ZIP_LIMITS)?;
        let bomb_err = bomb_archive
            .read(&bomb_archive.entries[0])
            .err()
            .ok_or("expected zip bomb rejection")?;
        assert!(bomb_err.contains("inflates past"), "{bomb_err}");

        // 3. Valid deflate stream shorter than declared size fails length check.
        let short_compressed = deflate_bytes(b"hello")?;
        let short_zip = craft_single_entry_zip("short.bin", 100, &short_compressed, 0);
        let short_archive = read_zip_entries(&short_zip, DSYM_UPLOAD_ZIP_LIMITS)?;
        let short_err = short_archive
            .read(&short_archive.entries[0])
            .err()
            .ok_or("expected length mismatch rejection")?;
        assert!(short_err.contains("inflates to 5 bytes"), "{short_err}");

        // 4. Valid deflated entry inflates and passes CRC verification cleanly.
        let payload = b"valid dsym payload bytes";
        let valid_comp = deflate_bytes(payload)?;
        let mut crc = Crc::new();
        crc.update(payload);
        let valid_zip = craft_single_entry_zip(
            "App.dSYM/Contents/Resources/DWARF/App",
            u32::try_from(payload.len())?,
            &valid_comp,
            crc.sum(),
        );
        let valid_archive = read_zip_entries(&valid_zip, DSYM_UPLOAD_ZIP_LIMITS)?;
        assert_eq!(
            valid_archive.read(&valid_archive.entries[0])?.as_ref(),
            payload
        );
        Ok(())
    }
}
