//! The files of a zip archive, read one at a time via [`ou_dsym::zip`] (#9922).

use std::borrow::Cow;

use crate::error::CliError;

pub use ou_dsym::zip::{
    ZipEntry, ZipLimits, DEFAULT_MAX_ZIP_ENTRY_BYTES, DEFAULT_MAX_ZIP_TOTAL_BYTES, MAX_ZIP_ENTRIES,
};

/// The files of an archive, each read only when asked.
#[derive(Debug)]
pub struct ZipArchive<'a> {
    inner: ou_dsym::zip::ZipArchive<'a>,
    /// The files the archive lists, in its order, folders left out.
    pub entries: Vec<ZipEntry>,
}

/// The files an archive lists, in its order, folders left out. Nothing is inflated until an
/// entry is read. Fails when the bytes are not a zip file, or its central directory is cut
/// short or corrupt.
pub fn read_zip_entries(bytes: &[u8], limits: ZipLimits) -> Result<ZipArchive<'_>, CliError> {
    let mut inner = ou_dsym::zip::read_zip_entries(bytes, limits).map_err(CliError::new)?;
    let entries = std::mem::take(&mut inner.entries);
    Ok(ZipArchive { inner, entries })
}

impl<'a> ZipArchive<'a> {
    /// The entry's bytes, read and checked: a stored entry's are a view into the archive's
    /// bytes. Fails when the entry cannot be read, or would pass a limit.
    pub fn read(&self, entry: &ZipEntry) -> Result<Cow<'a, [u8]>, CliError> {
        self.inner.read(entry).map_err(CliError::new)
    }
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

    fn u32_at(bytes: &[u8], offset: u64) -> u32 {
        let mut word = [0u8; 4];
        if let Ok(start) = usize::try_from(offset) {
            if let Some(slice) = bytes.get(start..start + 4) {
                word.copy_from_slice(slice);
            }
        }
        u32::from_le_bytes(word)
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
                "c.bin inflates past the 0 bytes it says it holds: the zip file is corrupt or a zip bomb.",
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
