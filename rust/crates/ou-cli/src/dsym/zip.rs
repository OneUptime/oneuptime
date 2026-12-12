//! The files of a zip archive, read one at a time, as `ZipArchive.ts` reads them (#9922).
//!
//! Teams ship dSYMs zipped: an Xcode archive's dSYMs folder, App Store Connect's "Download
//! dSYMs", a CI artifact. This lists an archive's files from its central directory (ZIP64 too)
//! and reads each only when asked: stored or deflated, its size and checksum checked.
//!
//! The archive is not trusted. Every offset is checked against the bytes given before it is
//! read; an entry is refused when it says, or turns out, to be larger than
//! [`ZipLimits::max_entry_bytes`] (inflating stops there, so a deflate bomb never inflates past
//! it), and reads stop once they add up to [`ZipLimits::max_total_bytes`].

use std::borrow::Cow;
use std::cell::Cell;

use flate2::{Crc, Decompress, FlushDecompress, Status};

use crate::error::CliError;

/// The most bytes one entry may hold uncompressed, unless the limits say otherwise.
pub const DEFAULT_MAX_ZIP_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// The most bytes all reads of one archive may return, unless the limits say otherwise.
pub const DEFAULT_MAX_ZIP_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The most entries an archive may list.
pub const MAX_ZIP_ENTRIES: u64 = 1_000_000;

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

/// How much an archive's entries may inflate to (`ZipReadOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipLimits {
    /// The most bytes one entry may hold uncompressed.
    pub max_entry_bytes: u64,
    /// The most bytes all reads of one archive may return together.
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

/// A file an archive lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// The entry's path in the archive: `MyApp.app.dSYM/Contents/Info.plist`.
    pub name: String,
    /// The size the archive gives for the entry's uncompressed bytes.
    pub uncompressed_size: u64,
    flags: u16,
    method: u16,
    crc: u32,
    compressed_size: u64,
    local_header_offset: u64,
}

/// The files of an archive, each read only when asked.
#[derive(Debug)]
pub struct ZipArchive<'a> {
    bytes: &'a [u8],
    limits: ZipLimits,
    /// What the reads of this archive have returned so far.
    total_bytes: Cell<u64>,
    /// The files the archive lists, in its order, folders left out.
    pub entries: Vec<ZipEntry>,
}

/// A central directory entry's sizes and local header offset.
struct Sizes {
    uncompressed_size: u64,
    compressed_size: u64,
    local_header_offset: u64,
}

fn corrupt(what: &str) -> CliError {
    CliError::new(format!("This zip file is corrupt: {what}."))
}

/// A number as `ZipArchive.ts` writes one it read as a double: exact to 2^53, and past it
/// rounded as JavaScript rounds it (an offset or a size that large is past any file anyway).
fn js_number(value: u64) -> String {
    (value as f64).to_string()
}

/// `N` bytes at `offset`, or zeros past the end: every read is checked against the bytes
/// before it is made, so the zeros are never read.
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

/// The bytes from `start` to `end`, both checked against the bytes before.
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

/// The files an archive lists, in its order, folders left out. Nothing is inflated until an
/// entry is read. Fails when the bytes are not a zip file, or its central directory is cut
/// short or corrupt.
pub fn read_zip_entries(bytes: &[u8], limits: ZipLimits) -> Result<ZipArchive<'_>, CliError> {
    let Some(end) = find_end_of_central_directory(bytes) else {
        return Err(CliError::new("This file is not a zip file."));
    };
    let mut entry_count = u64::from(u16_at(bytes, end + 10));
    let mut directory_size = u64::from(u32_at(bytes, end + 12));
    let mut directory_offset = u64::from(u32_at(bytes, end + 16));
    // Where the central directory must end: at the record that describes it.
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
        return Err(CliError::new(format!(
            "This zip file lists {} entries, more than the {MAX_ZIP_ENTRIES} OneUptime reads.",
            js_number(entry_count)
        )));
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

/// The end of central directory record: the last one in the final 65,557 bytes (the record
/// and the longest comment), preferring one whose comment ends where the bytes do.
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

/// Names are UTF-8 when flagged so, or when they read as UTF-8 (macOS's zip); else Latin-1.
fn decode_name(name: &[u8], flags: u16) -> String {
    if flags & FLAG_UTF8_NAME != 0 || std::str::from_utf8(name).is_ok() {
        return String::from_utf8_lossy(name).into_owned();
    }
    name.iter().copied().map(char::from).collect()
}

/// A central directory entry's sizes and local header offset, from its ZIP64 extra field
/// (`0x0001`) where the entry says `0xffffffff`. `None` when one it needs is not there.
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
            // The values the entry marks, in this order, and only those.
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
    /// The entry's bytes, read and checked: a stored entry's are a view into the archive's
    /// bytes. Fails when the entry cannot be read, or would pass a limit.
    pub fn read(&self, entry: &ZipEntry) -> Result<Cow<'a, [u8]>, CliError> {
        let name = &entry.name;
        let limits = self.limits;
        if entry.flags & FLAG_ENCRYPTED != 0 {
            return Err(CliError::new(format!(
                "{name} is encrypted; OneUptime reads only zip files without a password."
            )));
        }
        if entry.method != METHOD_STORED && entry.method != METHOD_DEFLATED {
            return Err(CliError::new(format!(
                "{name} is compressed with method {}; OneUptime reads only stored and deflated zip entries.",
                entry.method
            )));
        }
        if entry.uncompressed_size > limits.max_entry_bytes {
            return Err(CliError::new(format!(
                "{name} is {} bytes uncompressed, more than the {} OneUptime reads from one zip entry.",
                js_number(entry.uncompressed_size),
                js_number(limits.max_entry_bytes)
            )));
        }
        if u128::from(self.total_bytes.get()) + u128::from(entry.uncompressed_size)
            > u128::from(limits.max_total_bytes)
        {
            return Err(CliError::new(format!(
                "{name} would take this zip file past {} bytes uncompressed, more than OneUptime reads from one zip file.",
                js_number(limits.max_total_bytes)
            )));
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
            return Err(CliError::new(format!(
                "This zip file is truncated: {name} runs past the end of the file."
            )));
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

/// Inflates to exactly the size the entry gives. The output holds one byte more than that,
/// so a stream that would inflate past it stops there, and costs no more than that.
///
/// Node inflates in 16 KiB pieces and checks for an error in a piece before its size; here the
/// size is checked first. Only a stream that is both corrupt and too large could tell them
/// apart, and it is refused either way, with one message or the other.
fn inflate(compressed: &[u8], name: &str, size: u64) -> Result<Vec<u8>, CliError> {
    let limit = usize::try_from(size.max(1)).unwrap_or(usize::MAX);
    let mut data = vec![0; limit.saturating_add(1)];
    let mut inflater = Decompress::new(false);
    let status = inflater.decompress(compressed, &mut data, FlushDecompress::Finish);
    let produced = usize::try_from(inflater.total_out()).unwrap_or(usize::MAX);
    if produced > limit {
        return Err(CliError::new(format!(
            "{name} inflates past the {} bytes it says it holds: the zip file is corrupt or a zip bomb.",
            js_number(size)
        )));
    }
    if !matches!(status, Ok(Status::StreamEnd)) {
        return Err(corrupt(&format!("{name} cannot be inflated")));
    }
    data.truncate(produced);
    if byte_len(&data) != size {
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
    use crate::dsym::fixtures::{zip, ZipFile};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn set16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn set32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Where the central directory of a zip without a comment starts.
    fn directory(bytes: &[u8]) -> usize {
        let end = bytes.len() - 22;
        u32_at(bytes, end as u64 + 16) as usize
    }

    /// An entry's name, and what reading it gave: its bytes, or why it could not be read.
    type EntryRead = (String, Result<Vec<u8>, String>);

    /// The names of the entries, and each entry read in turn.
    fn read_all(bytes: &[u8], limits: ZipLimits) -> Result<Vec<EntryRead>, CliError> {
        let archive = read_zip_entries(bytes, limits)?;
        Ok(archive
            .entries
            .iter()
            .map(|entry| {
                let data = archive.read(entry).map(|data| data.to_vec());
                (entry.name.clone(), data.map_err(|error| error.message))
            })
            .collect())
    }

    /// Why the first entry that could not be read could not be.
    fn first_error(bytes: &[u8]) -> Result<Option<String>, CliError> {
        let read = read_all(bytes, ZipLimits::default())?;
        Ok(read.into_iter().find_map(|(_, data)| data.err()))
    }

    #[test]
    fn stored_deflated_and_zip64_entries_are_read_and_folders_left_out() -> TestResult {
        let dwarf = b"dwarf bytes ".repeat(100);
        let mut big = ZipFile::deflated("b.bin", &dwarf);
        big.zip64 = true;
        let files = [
            ZipFile::stored("a.txt", b"hello"),
            big,
            ZipFile::stored("folder/", b""),
        ];
        for zip64_end in [false, true] {
            let bytes = zip(&files, b"", zip64_end);
            let archive = read_zip_entries(&bytes, ZipLimits::default())?;
            let names: Vec<(&str, u64)> = archive
                .entries
                .iter()
                .map(|entry| (entry.name.as_str(), entry.uncompressed_size))
                .collect();
            assert_eq!(names, [("a.txt", 5), ("b.bin", 1200)]);
            let stored = archive.read(&archive.entries[0])?;
            assert!(matches!(stored, Cow::Borrowed(b"hello")));
            assert_eq!(
                archive.read(&archive.entries[1])?.as_ref(),
                dwarf.as_slice()
            );
        }
        Ok(())
    }

    #[test]
    fn a_zip64_field_is_found_among_others_and_gives_only_what_its_entry_marks() -> TestResult {
        let dwarf = b"dwarf bytes ".repeat(100);
        let mut timestamped = ZipFile::deflated("b.bin", &dwarf);
        timestamped.zip64 = true;
        // An extended timestamp field (0x5455) before it: flags, then a modification time.
        timestamped.extra = vec![0x55, 0x54, 5, 0, 1, 0, 0, 0, 0];
        let bytes = zip(&[timestamped], b"", false);
        assert_eq!(
            read_all(&bytes, ZipLimits::default())?,
            [("b.bin".to_string(), Ok(dwarf.clone()))]
        );

        // Its sizes marked, its offset not: the field's third value is not read.
        let mut sized = ZipFile::deflated("c.bin", &dwarf);
        sized.zip64 = true;
        let mut bytes = zip(&[sized], b"", false);
        let at = directory(&bytes);
        set32(&mut bytes, at + 42, 0);
        let field_offset = at + 46 + 5 + 4 + 16;
        bytes[field_offset..field_offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(
            read_all(&bytes, ZipLimits::default())?,
            [("c.bin".to_string(), Ok(dwarf))]
        );
        Ok(())
    }

    #[test]
    fn the_end_record_is_found_past_a_comment_and_bytes_after_it() -> TestResult {
        let files = [ZipFile::stored("a.txt", b"hello")];
        // A comment holding what looks like a record, whose comment would end past the file.
        let mut decoy = b"PK\x05\x06".to_vec();
        decoy.extend_from_slice(&[0; 16]);
        decoy.extend_from_slice(&[0xff, 0xff]);
        let mut trailing = zip(&files, b"", false);
        trailing.extend_from_slice(b"junk");
        for bytes in [
            zip(&files, b"built by CI", false),
            zip(&files, &decoy, false),
            trailing,
        ] {
            assert_eq!(read_all(&bytes, ZipLimits::default())?[0].0, "a.txt");
        }
        Ok(())
    }

    #[test]
    fn names_are_utf8_when_flagged_or_when_they_read_as_it_else_latin1() -> TestResult {
        let named = |name: &[u8], flags: u16| ZipFile {
            name: name.to_vec(),
            flags,
            ..ZipFile::stored("", b"x")
        };
        let bytes = zip(
            &[
                named(b"caf\xc3\xa9", 0),
                named(b"caf\xe9", 0),
                named(b"caf\xe9", 0x0800),
            ],
            b"",
            false,
        );
        let names: Vec<String> = read_all(&bytes, ZipLimits::default())?
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["café", "café", "caf\u{fffd}"]);
        Ok(())
    }

    #[test]
    fn an_archive_whose_directory_is_cut_short_or_corrupt_is_refused_saying_which() {
        let files = [ZipFile::stored("a.txt", b"hello")];
        let bytes = zip(&files, b"", false);
        let at = directory(&bytes);
        let end = bytes.len() - 22;
        let patched = |at: usize, value: u32| {
            let mut bytes = bytes.clone();
            set32(&mut bytes, at, value);
            bytes
        };
        let zip64 = zip(&files, b"", true);
        let locator = zip64.len() - 22 - 20;
        let zip64_end = u32_at(&zip64, locator as u64 + 8) as usize;
        let zip64_patched = |at: usize, value: u64| {
            let mut bytes = zip64.clone();
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
            bytes
        };
        let mut long_name = bytes.clone();
        set16(&mut long_name, at + 28, 1000);
        let mut no_zip64_sizes = bytes.clone();
        set32(&mut no_zip64_sizes, at + 20, u32::MAX);
        let mut wrong_field = no_zip64_sizes.clone();
        // A four-byte extra field of another kind, in place of the name's last bytes.
        set16(&mut wrong_field, at + 28, 1);
        set16(&mut wrong_field, at + 30, 4);
        let mut big = ZipFile::stored("a.txt", b"hello");
        big.zip64 = true;
        let zip64_entry = zip(&[big], b"", false);
        let zip64_at = directory(&zip64_entry);
        let mut short_field = zip64_entry.clone();
        set16(&mut short_field, zip64_at + 46 + 5 + 2, 8);
        let mut long_field = zip64_entry.clone();
        set16(&mut long_field, zip64_at + 46 + 5 + 2, 100);

        let cases: Vec<(Vec<u8>, &str)> = vec![
            (b"PK\x03\x04 not a zip".to_vec(), "This file is not a zip file."),
            (
                [b"PK\x03\x04".as_slice(), &[0; 40]].concat(),
                "This file is not a zip file.",
            ),
            (
                zip64_patched(locator + 8, 0),
                "This zip file is corrupt: its ZIP64 end of central directory record is missing.",
            ),
            (
                zip64_patched(locator + 8, u64::MAX),
                "This zip file is corrupt: its ZIP64 end of central directory record is missing.",
            ),
            (
                zip64_patched(zip64_end + 32, 1_000_001),
                "This zip file lists 1000001 entries, more than the 1000000 OneUptime reads.",
            ),
            (
                zip64_patched(zip64_end + 32, u64::MAX),
                "This zip file lists 18446744073709552000 entries, more than the 1000000 OneUptime reads.",
            ),
            (
                patched(end + 12, 1000),
                "This zip file is corrupt: its central directory runs past where it should end.",
            ),
            (
                patched(at, 0),
                "This zip file is corrupt: entry 1 of its 1 is missing from its central directory.",
            ),
            (
                {
                    let mut two = bytes.clone();
                    set16(&mut two, end + 10, 2);
                    two
                },
                "This zip file is corrupt: entry 2 of its 2 is missing from its central directory.",
            ),
            (
                long_name,
                "This zip file is corrupt: entry 1 of its 1 runs past the end of its central directory.",
            ),
            (
                no_zip64_sizes,
                "This zip file is corrupt: a.txt is missing the ZIP64 sizes its entry needs.",
            ),
            (
                wrong_field,
                "This zip file is corrupt: a is missing the ZIP64 sizes its entry needs.",
            ),
            (
                short_field,
                "This zip file is corrupt: a.txt is missing the ZIP64 sizes its entry needs.",
            ),
            (
                long_field,
                "This zip file is corrupt: a.txt is missing the ZIP64 sizes its entry needs.",
            ),
        ];
        for (bytes, message) in cases {
            assert_eq!(
                read_zip_entries(&bytes, ZipLimits::default()).err(),
                Some(CliError::new(message))
            );
        }
    }

    #[test]
    fn an_entry_that_cannot_be_read_is_refused_saying_why() -> TestResult {
        let stored = zip(&[ZipFile::stored("a.txt", b"hello")], b"", false);
        let at = directory(&stored);
        let patched = |bytes: &[u8], at: usize, value: u32| {
            let mut bytes = bytes.to_vec();
            set32(&mut bytes, at, value);
            bytes
        };
        let data = b"dwarf bytes ".repeat(100);
        let deflated = zip(&[ZipFile::deflated("b.bin", &data)], b"", false);
        let deflated_at = directory(&deflated);
        let mut garbage = deflated.clone();
        garbage[30 + 5] = 0xff;
        let one_byte = zip(&[ZipFile::deflated("c.bin", b"x")], b"", false);

        let cases: Vec<(Vec<u8>, &str)> = vec![
            (
                {
                    let mut bytes = stored.clone();
                    set16(&mut bytes, at + 8, 1);
                    bytes
                },
                "a.txt is encrypted; OneUptime reads only zip files without a password.",
            ),
            (
                {
                    let mut bytes = stored.clone();
                    set16(&mut bytes, at + 10, 12);
                    bytes
                },
                "a.txt is compressed with method 12; OneUptime reads only stored and deflated zip entries.",
            ),
            (
                patched(&stored, at + 42, 1),
                "This zip file is corrupt: a.txt has no local header.",
            ),
            (
                patched(&stored, at + 42, u32::MAX - 1),
                "This zip file is corrupt: a.txt has no local header.",
            ),
            (
                patched(&stored, at + 20, 1_000_000),
                "This zip file is truncated: a.txt runs past the end of the file.",
            ),
            (
                patched(&stored, at + 24, 6),
                "This zip file is corrupt: a.txt is stored as 5 bytes but says it holds 6.",
            ),
            (
                patched(&stored, at + 16, 0),
                "This zip file is corrupt: a.txt's checksum does not match its bytes.",
            ),
            (
                patched(&deflated, deflated_at + 24, 10),
                "b.bin inflates past the 10 bytes it says it holds: the zip file is corrupt or a zip bomb.",
            ),
            (
                garbage,
                "This zip file is corrupt: b.bin cannot be inflated.",
            ),
            (
                patched(&deflated, deflated_at + 24, 1205),
                "This zip file is corrupt: b.bin inflates to 1200 bytes, not the 1205 it says it holds.",
            ),
            (
                patched(&one_byte, directory(&one_byte) + 24, 0),
                "This zip file is corrupt: c.bin inflates to 1 bytes, not the 0 it says it holds.",
            ),
            (
                // Cut inside the deflated bytes, the end of central directory moved up.
                {
                    let mut cut = deflated[..40].to_vec();
                    cut.extend_from_slice(&deflated[deflated_at..]);
                    let size = deflated.len() - deflated_at;
                    set32(&mut cut, 40 + 20, 10);
                    set32(&mut cut, 40 + size - 22 + 16, 40);
                    cut
                },
                "This zip file is corrupt: b.bin cannot be inflated.",
            ),
        ];
        for (bytes, message) in cases {
            assert_eq!(first_error(&bytes)?.as_deref(), Some(message));
        }
        Ok(())
    }

    #[test]
    fn reads_stop_at_the_size_of_an_entry_and_of_the_archive() -> TestResult {
        let bytes = zip(
            &[
                ZipFile::stored("a.txt", b"hello"),
                ZipFile::stored("b.txt", b"world"),
            ],
            b"",
            false,
        );
        let entry_limit = ZipLimits {
            max_entry_bytes: 4,
            max_total_bytes: 100,
        };
        assert_eq!(
            read_all(&bytes, entry_limit)?[0].1,
            Err("a.txt is 5 bytes uncompressed, more than the 4 OneUptime reads from one zip entry.".to_string())
        );
        let total_limit = ZipLimits {
            max_entry_bytes: 100,
            max_total_bytes: 8,
        };
        let read = read_all(&bytes, total_limit)?;
        assert_eq!(read[0].1, Ok(b"hello".to_vec()));
        assert_eq!(
            read[1].1,
            Err("b.txt would take this zip file past 8 bytes uncompressed, more than OneUptime reads from one zip file.".to_string())
        );
        assert_eq!(ZipLimits::default().max_entry_bytes, 512 * 1024 * 1024);
        assert_eq!(ZipLimits::default().max_total_bytes, 2 * 1024 * 1024 * 1024);
        Ok(())
    }
}
