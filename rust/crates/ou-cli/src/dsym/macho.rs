//! An Apple binary's function symbols, read from its Mach-O file via [`ou_dsym::macho`] (#9922).

use super::AppleSymbolFile;
use crate::error::CliError;

pub use ou_dsym::macho::is_mach_o_file;

/// Every slice of the file that has a UUID and a `__TEXT` segment, with its function symbols:
/// one for a thin file, one per architecture for a universal one. Fails when the bytes are not
/// a Mach-O file, or are cut short or corrupt.
pub fn read_mach_o_symbol_files(
    bytes: &[u8],
    binary_name: &str,
) -> Result<Vec<AppleSymbolFile>, CliError> {
    ou_dsym::macho::read_mach_o_symbol_files(bytes, binary_name).map_err(CliError::new)
}

/// The first `max` UTF-16 code units of `text`, as JavaScript's `slice` counts them, less the
/// first half of a surrogate pair the cut would split.
pub(super) fn truncate_utf16(text: &str, max: usize) -> String {
    ou_dsym::macho::truncate_utf16(text, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsym::fixtures::{
        universal, MachO, SectionSpec, SymbolSpec, APP_UUID, CPU_TYPE_ARM64, CPU_TYPE_X86_64,
        FRAMEWORK_UUID, PURE_INSTRUCTIONS, TEXT_BASE,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn read(bytes: &[u8]) -> Result<Vec<AppleSymbolFile>, String> {
        read_mach_o_symbol_files(bytes, "MyApp").map_err(|error| error.message)
    }

    fn symbols(file: &AppleSymbolFile) -> Vec<(u64, &str)> {
        file.symbols
            .iter()
            .map(|symbol| (symbol.offset, symbol.name.as_str()))
            .collect()
    }

    /// `bytes` with the little-endian `value` written at `at`.
    fn patched(mut bytes: Vec<u8>, at: usize, value: u32) -> Vec<u8> {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        bytes
    }

    #[test]
    fn a_dsym_gives_its_uuid_architecture_and_functions() -> TestResult {
        let files = read(&MachO::app().build())?;
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file.debug_id, APP_UUID);
        assert_eq!(file.architecture, "arm64");
        assert_eq!(file.binary_name, "MyApp");
        // The code ends where __text does: __cstring holds no instructions.
        assert_eq!(file.text_end_offset, 0x4100);
        assert_eq!(
            symbols(file),
            [
                (0x4000, "main"),
                (0x4020, "helper"),
                (0x4040, "$s5MyApp4mainyyF")
            ]
        );
        Ok(())
    }

    #[test]
    fn thirty_two_bit_and_big_endian_files_read_alike() -> TestResult {
        for (is64, little_endian) in [(false, true), (true, false), (false, false)] {
            let mut app = MachO::app().rebased(0x1000);
            app.is64 = is64;
            app.little_endian = little_endian;
            let files = read(&app.build())?;
            assert_eq!(files[0].debug_id, APP_UUID, "{is64} {little_endian}");
            assert_eq!(files[0].text_end_offset, 0x4100);
            assert_eq!(symbols(&files[0])[2], (0x4040, "$s5MyApp4mainyyF"));
        }
        Ok(())
    }

    #[test]
    fn architectures_are_named_as_apple_names_them() -> TestResult {
        for (cpu_type, cpu_subtype, name) in [
            (CPU_TYPE_ARM64, 0, "arm64"),
            // The capability bits above the subtype are not part of it.
            (CPU_TYPE_ARM64, 0x8000_0002, "arm64e"),
            (0x0200_000c, 1, "arm64_32"),
            (CPU_TYPE_X86_64, 3, "x86_64"),
            (CPU_TYPE_X86_64, 8, "x86_64h"),
            (12, 6, "armv6"),
            (12, 9, "armv7"),
            (12, 11, "armv7s"),
            (12, 12, "armv7k"),
            (12, 0, "arm"),
            (7, 3, "i386"),
            (18, 0x8000_0001, "cpu-18-1"),
        ] {
            let mut app = MachO::app();
            app.cpu_type = cpu_type;
            app.cpu_subtype = cpu_subtype;
            assert_eq!(read(&app.build())?[0].architecture, name);
        }
        Ok(())
    }

    #[test]
    fn a_file_without_a_uuid_or_a_text_segment_holds_nothing_to_look_up() -> TestResult {
        let mut no_uuid = MachO::app();
        no_uuid.uuid = None;
        assert!(read(&no_uuid.build())?.is_empty());

        let mut no_text = MachO::app();
        no_text.segments[0].name = "__DATA";
        assert!(read(&no_text.build())?.is_empty());

        // Without a symbol table it is still a binary, with no symbols.
        let mut no_table = MachO::app();
        no_table.symbols = None;
        let files = read(&no_table.build())?;
        assert!(files[0].symbols.is_empty());
        assert_eq!(files[0].text_end_offset, 0x4100);
        Ok(())
    }

    #[test]
    fn only_named_functions_inside_the_code_are_kept_one_name_an_offset() -> TestResult {
        let at = |offset: u64| TEXT_BASE + offset;
        let function = SymbolSpec::function;
        let mut app = MachO::app();
        app.symbols = Some(vec![
            function("_main", at(0x4000), true),
            // A debugging (STAB) entry, an undefined symbol, and one in __cstring.
            SymbolSpec {
                kind: 0x24,
                ..function("_note", at(0x4004), false)
            },
            SymbolSpec {
                kind: 0x01,
                section: 0,
                ..function("_printf", 0, true)
            },
            SymbolSpec {
                section: 2,
                ..function("_kGreeting", at(0x4100), true)
            },
            // Before the base, and where the code ends.
            function("_before", TEXT_BASE - 0x10, true),
            function("_past", at(0x4100), true),
            // No name: index 0, past the table, the NUL after "_main", or "_" alone.
            SymbolSpec {
                string_index: Some(0),
                ..function("_unnamed", at(0x4060), true)
            },
            SymbolSpec {
                string_index: Some(u32::MAX),
                ..function("_beyond", at(0x4064), true)
            },
            SymbolSpec {
                string_index: Some(6),
                ..function("_empty", at(0x4068), true)
            },
            function("_", at(0x406c), true),
            // One name an offset: the external one, else the first.
            function("_local_twin", at(0x4080), false),
            function("_external_twin", at(0x4080), true),
            function("_first_local", at(0x40a0), false),
            function("_second_local", at(0x40a0), false),
            // A name without C's underscore is kept whole.
            function("plain", at(0x40c0), true),
        ]);
        let files = read(&app.build())?;
        assert_eq!(
            symbols(&files[0]),
            [
                (0x4000, "main"),
                (0x4080, "external_twin"),
                (0x40a0, "first_local"),
                (0x40c0, "plain")
            ]
        );
        Ok(())
    }

    #[test]
    fn a_long_name_is_cut_at_4096_utf16_units_and_bad_utf8_is_replaced() -> TestResult {
        let at = |offset: u64| TEXT_BASE + offset;
        let mut bad = b"_caf".to_vec();
        bad.extend_from_slice(&[0xc3, 0x28, b'x', 0xf0, 0x9f, 0x98]);
        let mut app = MachO::app();
        app.symbols = Some(vec![
            SymbolSpec::function(&format!("_{}", "a".repeat(5000)), at(0x4000), true),
            // The cut would split the pair: the whole character goes.
            SymbolSpec::function(
                &format!("_{}\u{1f600}z", "b".repeat(4095)),
                at(0x4010),
                true,
            ),
            SymbolSpec {
                name: bad,
                ..SymbolSpec::function("", at(0x4020), true)
            },
        ]);
        let files = read(&app.build())?;
        let names: Vec<&str> = symbols(&files[0])
            .into_iter()
            .map(|(_, name)| name)
            .collect();
        assert_eq!(
            names,
            [
                "a".repeat(4096),
                "b".repeat(4095),
                "caf\u{fffd}(x\u{fffd}".to_string()
            ]
        );
        assert_eq!(truncate_utf16("ab\u{1f600}", 4), "ab\u{1f600}");
        Ok(())
    }

    #[test]
    fn names_adding_up_to_more_than_twice_the_string_table_are_refused() {
        // Each symbol names a later suffix of one long name: real tables never overlap.
        let long = format!("_{}", "a".repeat(400));
        let mut app = MachO::app();
        let mut symbols = vec![SymbolSpec::function(&long, TEXT_BASE + 0x4000, true)];
        for index in 2..400_u32 {
            symbols.push(SymbolSpec {
                string_index: Some(index),
                name: Vec::new(),
                ..SymbolSpec::function("", TEXT_BASE + 0x4000 + u64::from(index), true)
            });
        }
        app.symbols = Some(symbols);
        assert_eq!(
            read(&app.build()),
            Err(
                "MyApp is corrupt: its symbols' names add up to more than twice its string table."
                    .to_string()
            )
        );
    }

    #[test]
    fn the_code_ends_where_its_last_section_of_instructions_ends() -> TestResult {
        let code = |address: u64, size: u64| SectionSpec {
            address,
            size,
            flags: PURE_INSTRUCTIONS,
        };
        let mut app = MachO::app();
        // One that ends sooner, and one whose end no double holds exactly: neither moves it.
        app.segments[0].sections.push(code(TEXT_BASE + 0x10, 0x20));
        app.segments[0]
            .sections
            .push(code(TEXT_BASE + 0x5000, u64::MAX - 7));
        assert_eq!(read(&app.build())?[0].text_end_offset, 0x4100);
        app.segments[0]
            .sections
            .push(code(TEXT_BASE + 0x6000, 0x80));
        assert_eq!(read(&app.build())?[0].text_end_offset, 0x6080);
        Ok(())
    }

    #[test]
    fn a_name_many_symbols_share_is_read_once() -> TestResult {
        // As many names as the test above refuses, but all at one index: read once, they fit.
        let long = format!("_{}", "a".repeat(400));
        let mut app = MachO::app();
        let mut symbols = vec![SymbolSpec::function(&long, TEXT_BASE + 0x4000, true)];
        for index in 2..256_u32 {
            symbols.push(SymbolSpec {
                string_index: Some(1),
                name: Vec::new(),
                ..SymbolSpec::function("", TEXT_BASE + 0x4000 + u64::from(index), true)
            });
        }
        app.symbols = Some(symbols);
        let files = read(&app.build())?;
        assert_eq!(files[0].symbols.len(), 255);
        assert!(files[0]
            .symbols
            .iter()
            .all(|symbol| symbol.name == long[1..]));
        Ok(())
    }

    #[test]
    fn the_first_uuid_is_the_binarys_and_other_load_commands_are_passed_over() -> TestResult {
        let app = MachO::app();
        let bytes = app.build();
        let symtab = app.symtab_offset();
        // The symbol table's load command made a second UUID, then a dynamic symbol table's.
        for command in [0x1b, 0x0b] {
            let files = read(&patched(bytes.clone(), symtab, command))?;
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].debug_id, APP_UUID);
            assert!(files[0].symbols.is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_file_that_is_cut_short_or_corrupt_is_refused_saying_which() {
        let app = MachO::app();
        let bytes = app.build();
        let segment = app.first_segment_offset();
        let symtab = app.symtab_offset();
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (vec![0; 4], "MyApp is not a Mach-O file."),
            (
                bytes[..20].to_vec(),
                "MyApp is truncated: the file ends inside its Mach-O header.",
            ),
            (
                patched(bytes.clone(), 16, 65_537),
                "MyApp is corrupt: it lists 65537 load commands, more than the 65536 OneUptime reads.",
            ),
            (
                patched(bytes.clone(), 20, 64 * 1024 * 1024 + 1),
                "MyApp is corrupt: its load commands take 67108865 bytes, more than the 67108864 OneUptime reads.",
            ),
            (
                patched(bytes.clone(), 20, 100_000),
                "MyApp is truncated: its load commands run past the end of the file.",
            ),
            (
                patched(bytes.clone(), 16, 36),
                "MyApp is corrupt: it lists 36 load commands in 280 bytes, too few to hold them.",
            ),
            (
                patched(bytes.clone(), 16, 4),
                "MyApp is corrupt: load command 4 of 4 runs past the end of its load commands.",
            ),
            (
                patched(bytes.clone(), 36, 4),
                "MyApp is corrupt: load command 1 of 3 says it is 4 bytes long, too short for a load command.",
            ),
            (
                patched(bytes.clone(), 36, 1000),
                "MyApp is corrupt: load command 1 of 3 runs past the end of its load commands.",
            ),
            (
                patched(bytes.clone(), 36, 16),
                "MyApp is corrupt: its UUID load command is 16 bytes long, too short for a UUID.",
            ),
            (
                patched(bytes.clone(), segment + 4, 64),
                "MyApp is corrupt: a segment load command is 64 bytes long, too short for a segment.",
            ),
            (
                patched(bytes.clone(), segment + 64, 3),
                "MyApp is corrupt: its segment __TEXT lists 3 sections, more than its load command holds.",
            ),
            (
                patched(bytes.clone(), symtab + 4, 16),
                "MyApp is corrupt: its symbol table load command is 16 bytes long, too short for one.",
            ),
            (
                patched(bytes.clone(), symtab + 12, 16 * 1024 * 1024 + 1),
                "MyApp is corrupt: its symbol table lists 16777217 symbols, more than the 16777216 OneUptime reads.",
            ),
            (
                patched(bytes.clone(), symtab + 8, bytes.len() as u32),
                "MyApp is truncated: its symbol table runs past the end of the file.",
            ),
            (
                patched(bytes.clone(), symtab + 20, 100_000),
                "MyApp is truncated: its string table runs past the end of the file.",
            ),
        ];
        for (bytes, message) in cases {
            assert_eq!(read(&bytes), Err(message.to_string()));
        }
    }

    #[test]
    fn a_universal_file_is_read_slice_by_slice() -> TestResult {
        let mut intel = MachO::with_uuid(FRAMEWORK_UUID);
        intel.cpu_type = CPU_TYPE_X86_64;
        intel.cpu_subtype = 3;
        let slices = [
            (CPU_TYPE_ARM64, 0, MachO::app().build()),
            (CPU_TYPE_X86_64, 3, intel.build()),
        ];
        for is64 in [false, true] {
            let files = read(&universal(&slices, is64))?;
            let read: Vec<(&str, &str)> = files
                .iter()
                .map(|file| (file.architecture.as_str(), file.debug_id.as_str()))
                .collect();
            assert_eq!(read, [("arm64", APP_UUID), ("x86_64", FRAMEWORK_UUID)]);
        }

        // A slice without a UUID holds nothing to look up.
        let mut no_uuid = MachO::app();
        no_uuid.uuid = None;
        assert!(read(&universal(&[(CPU_TYPE_ARM64, 0, no_uuid.build())], false))?.is_empty());
        Ok(())
    }

    #[test]
    fn a_universal_file_that_is_cut_short_or_corrupt_is_refused_saying_which() {
        let app = MachO::app().build();
        let fat = universal(&[(CPU_TYPE_ARM64, 0, app.clone())], false);
        let mut two_listed = fat[..40].to_vec();
        two_listed[4..8].copy_from_slice(&2_u32.to_be_bytes());
        let mut not_mach_o = fat.clone();
        not_mach_o[32..36].copy_from_slice(&[0; 4]);
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (
                fat[..4].to_vec(),
                "MyApp is truncated: the file ends inside its universal header.",
            ),
            (
                two_listed,
                "MyApp is truncated: the file ends inside its list of architectures.",
            ),
            (
                fat[..fat.len() - 1].to_vec(),
                "MyApp is truncated: its arm64 slice runs past the end of the file.",
            ),
            (
                not_mach_o,
                "MyApp is corrupt: its arm64 slice is not a Mach-O file.",
            ),
            (
                universal(&[(CPU_TYPE_ARM64, 0, app[..20].to_vec())], true),
                "MyApp (arm64) is truncated: its slice ends inside its Mach-O header.",
            ),
            // A Java class file: 0xcafebabe, then its version, 52.
            (
                vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52],
                "MyApp is not a Mach-O file.",
            ),
        ];
        for (bytes, message) in cases {
            assert_eq!(read(&bytes), Err(message.to_string()));
        }
    }

    #[test]
    fn a_mach_o_file_is_told_by_its_first_bytes() {
        assert!(is_mach_o_file(&[0xcf, 0xfa, 0xed, 0xfe]));
        assert!(is_mach_o_file(&[0xfe, 0xed, 0xfa, 0xce]));
        // A universal header cut short is still one, to be refused as cut short.
        assert!(is_mach_o_file(&[0xca, 0xfe, 0xba, 0xbf, 0]));
        assert!(!is_mach_o_file(&[0xcf, 0xfa, 0xed]));
        assert!(!is_mach_o_file(b"PK\x03\x04"));
    }
}
