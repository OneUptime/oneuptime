//! An Apple binary's function symbols, read from its Mach-O file, as `MachOSymbols.ts` reads
//! them (#9922).
//!
//! A dSYM's DWARF file is a Mach-O file (`MH_DSYM`) holding the symbol table of the build it
//! was made for; an executable that is not stripped holds one too. Per architecture this reads
//! the UUID (`LC_UUID`), where `__TEXT` is loaded (the base every offset is measured from),
//! which sections hold instructions, and the function symbols of the symbol table. A universal
//! (fat) file is read slice by slice.
//!
//! The bytes are not trusted: every offset and size is checked against the bytes of the file
//! (or of its slice) before it is read, and the counts a file gives are capped. A file that is
//! not Mach-O, is cut short or is corrupt is refused with an error that says which.

use std::collections::HashMap;

use super::{AppleSymbol, AppleSymbolFile, MAX_APPLE_SYMBOLS, MAX_APPLE_SYMBOL_NAME_LENGTH};
use crate::error::CliError;

const MH_MAGIC: u32 = 0xfeed_face;
const MH_CIGAM: u32 = 0xcefa_edfe;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_CIGAM_64: u32 = 0xcffa_edfe;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;

/// Java class files start with `0xcafebabe` too, followed by their version (45 and up). Like
/// file(1) and LLVM, a universal binary is one that lists fewer than 43 architectures.
const MAX_FAT_ARCHITECTURES: u32 = 42;

const LC_SEGMENT: u32 = 0x1;
const LC_SYMTAB: u32 = 0x2;
const LC_SEGMENT_64: u32 = 0x19;
const LC_UUID: u32 = 0x1b;

const FAT_HEADER_SIZE: usize = 8;
const FAT_ARCH_SIZE: usize = 20;
const FAT_ARCH_64_SIZE: usize = 32;
const MACH_HEADER_SIZE: usize = 28;
const MACH_HEADER_64_SIZE: usize = 32;
const LOAD_COMMAND_SIZE: u32 = 8;
const UUID_COMMAND_SIZE: u32 = 24;
const UUID_SIZE: usize = 16;
const SYMTAB_COMMAND_SIZE: u32 = 24;
const SEGMENT_COMMAND_SIZE: u32 = 56;
const SEGMENT_COMMAND_64_SIZE: u32 = 72;
const SECTION_SIZE: u32 = 68;
const SECTION_64_SIZE: u32 = 80;
const SEGMENT_NAME_SIZE: usize = 16;
const NLIST_SIZE: u64 = 12;
const NLIST_64_SIZE: u64 = 16;

const N_STAB: u8 = 0xe0;
const N_TYPE: u8 = 0x0e;
const N_SECT: u8 = 0x0e;
const N_EXT: u8 = 0x01;

const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x400;

/// `n_sect` is one byte: 1 to 255 name a section, 0 (`NO_SECT`) none.
const MAX_SECTION_NUMBER: usize = 255;

const CPU_TYPE_X86: u32 = 7;
const CPU_TYPE_ARM: u32 = 12;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_TYPE_ARM64_32: u32 = 0x0200_000c;
/// A cpusubtype's top 8 bits are capabilities (pointer authentication, LIB64).
const CPU_SUBTYPE_MASK: u32 = 0x00ff_ffff;
const CPU_SUBTYPE_ARM64E: u32 = 2;
const CPU_SUBTYPE_X86_64_H: u32 = 8;

/// The most load commands, and bytes of them, one file may have.
const MAX_LOAD_COMMANDS: u32 = 65_536;
const MAX_LOAD_COMMAND_BYTES: u32 = 64 * 1024 * 1024;
/// The most entries a symbol table may list; [`MAX_APPLE_SYMBOLS`] of them are kept.
const MAX_SYMBOL_TABLE_ENTRIES: u32 = 16 * 1024 * 1024;
/// Bytes enough for the longest name kept, however its UTF-8 is written.
const MAX_NAME_BYTES: u64 = (MAX_APPLE_SYMBOL_NAME_LENGTH * 4) as u64;
const UNDERSCORE: u8 = 0x5f;

const TWO_TO_THE_32: f64 = 4_294_967_296.0;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A 64-bit address or size, as two 32-bit halves, as `MachOSymbols.ts` keeps one.
#[derive(Debug, Clone, Copy)]
struct Address {
    high: u32,
    low: u32,
}

impl Address {
    fn low(low: u32) -> Self {
        Self { high: 0, low }
    }
}

#[derive(Debug, Clone, Copy)]
struct Section {
    address: Address,
    size: Address,
    holds_instructions: bool,
}

#[derive(Debug, Clone, Copy)]
struct SymbolTable {
    symbols_offset: u32,
    symbol_count: u32,
    strings_offset: u32,
    strings_size: u32,
}

/// The bytes a file's or a slice's messages are about.
struct Slice<'a> {
    bytes: &'a [u8],
    /// Who a message is about: `MyApp`, or `MyApp (arm64)` in a universal file.
    label: String,
    /// What a message calls the bytes read: `the file`, or `its slice`.
    whole: &'static str,
}

impl Slice<'_> {
    fn truncated(&self, what: &str) -> CliError {
        CliError::new(format!("{} is truncated: {what}.", self.label))
    }

    fn corrupt(&self, what: &str) -> CliError {
        CliError::new(format!("{} is corrupt: {what}.", self.label))
    }
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    offset: u64,
    string_index: u32,
    is_external: bool,
    /// Its place in the symbol table, which decides between equal offsets.
    table_index: usize,
}

/// `N` bytes at `offset`, or zeros past the end: every read is checked against the bytes
/// before it is made, so the zeros are never read.
fn word<const N: usize>(bytes: &[u8], offset: u64) -> [u8; N] {
    usize::try_from(offset)
        .ok()
        .and_then(|at| bytes.get(at..))
        .and_then(|rest| rest.get(..N))
        .and_then(|word| word.try_into().ok())
        .unwrap_or([0; N])
}

fn u8_at(bytes: &[u8], offset: u64) -> u8 {
    word::<1>(bytes, offset)[0]
}

fn u32_at(bytes: &[u8], offset: u64, little_endian: bool) -> u32 {
    let word = word(bytes, offset);
    if little_endian {
        u32::from_le_bytes(word)
    } else {
        u32::from_be_bytes(word)
    }
}

fn u64_be_at(bytes: &[u8], offset: u64) -> u64 {
    u64::from_be_bytes(word(bytes, offset))
}

fn address_at(bytes: &[u8], offset: u64, little_endian: bool) -> Address {
    if little_endian {
        Address {
            low: u32_at(bytes, offset, true),
            high: u32_at(bytes, offset + 4, true),
        }
    } else {
        Address {
            high: u32_at(bytes, offset, false),
            low: u32_at(bytes, offset + 4, false),
        }
    }
}

/// How far `to` is past `from`, computed as `MachOSymbols.ts` computes it with doubles: exact
/// while the distance is below 2^53.
fn distance(from: Address, to: Address) -> f64 {
    (f64::from(to.high) - f64::from(from.high)) * TWO_TO_THE_32
        + (f64::from(to.low) - f64::from(from.low))
}

fn byte_len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

fn is_thin_magic(magic: u32) -> bool {
    matches!(magic, MH_MAGIC | MH_CIGAM | MH_MAGIC_64 | MH_CIGAM_64)
}

fn is_thin_mach_o(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && is_thin_magic(u32_at(bytes, 0, true))
}

/// Whether the bytes start like a Mach-O file: thin, in either byte order, or universal.
pub fn is_mach_o_file(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    if is_thin_magic(u32_at(bytes, 0, true)) {
        return true;
    }
    let fat_magic = u32_at(bytes, 0, false);
    if fat_magic != FAT_MAGIC && fat_magic != FAT_MAGIC_64 {
        return false;
    }
    bytes.len() < 8 || u32_at(bytes, 4, false) <= MAX_FAT_ARCHITECTURES
}

/// `arm64`, `arm64e`, `x86_64`, `armv7`, ... as Apple's tools name them.
fn architecture_name(cpu_type: u32, cpu_subtype: u32) -> String {
    let subtype = cpu_subtype & CPU_SUBTYPE_MASK;
    let name = match cpu_type {
        CPU_TYPE_ARM64 if subtype == CPU_SUBTYPE_ARM64E => "arm64e",
        CPU_TYPE_ARM64 => "arm64",
        CPU_TYPE_ARM64_32 => "arm64_32",
        CPU_TYPE_X86_64 if subtype == CPU_SUBTYPE_X86_64_H => "x86_64h",
        CPU_TYPE_X86_64 => "x86_64",
        CPU_TYPE_ARM => match subtype {
            6 => "armv6",
            9 => "armv7",
            11 => "armv7s",
            12 => "armv7k",
            _ => "arm",
        },
        CPU_TYPE_X86 => "i386",
        _ => return format!("cpu-{cpu_type}-{subtype}"),
    };
    name.to_string()
}

/// Every slice of the file that has a UUID and a `__TEXT` segment, with its function symbols:
/// one for a thin file, one per architecture for a universal one. Fails when the bytes are not
/// a Mach-O file, or are cut short or corrupt.
pub fn read_mach_o_symbol_files(
    bytes: &[u8],
    binary_name: &str,
) -> Result<Vec<AppleSymbolFile>, CliError> {
    if !is_mach_o_file(bytes) {
        return Err(CliError::new(format!(
            "{binary_name} is not a Mach-O file."
        )));
    }
    let fat_magic = u32_at(bytes, 0, false);
    if fat_magic == FAT_MAGIC || fat_magic == FAT_MAGIC_64 {
        return read_universal_file(bytes, binary_name, fat_magic == FAT_MAGIC_64);
    }
    let slice = Slice {
        bytes,
        label: binary_name.to_string(),
        whole: "the file",
    };
    Ok(read_slice(&slice, binary_name)?.into_iter().collect())
}

fn read_universal_file(
    bytes: &[u8],
    binary_name: &str,
    is64: bool,
) -> Result<Vec<AppleSymbolFile>, CliError> {
    if bytes.len() < FAT_HEADER_SIZE {
        return Err(CliError::new(format!(
            "{binary_name} is truncated: the file ends inside its universal header."
        )));
    }
    // At most MAX_FAT_ARCHITECTURES: is_mach_o_file said so.
    let count = u32_at(bytes, 4, false) as usize;
    let entry_size = if is64 {
        FAT_ARCH_64_SIZE
    } else {
        FAT_ARCH_SIZE
    };
    if FAT_HEADER_SIZE + count * entry_size > bytes.len() {
        return Err(CliError::new(format!(
            "{binary_name} is truncated: the file ends inside its list of architectures."
        )));
    }

    let mut files = Vec::new();
    for index in 0..count {
        let entry = (FAT_HEADER_SIZE + index * entry_size) as u64;
        let architecture =
            architecture_name(u32_at(bytes, entry, false), u32_at(bytes, entry + 4, false));
        let (offset, size) = if is64 {
            (u64_be_at(bytes, entry + 8), u64_be_at(bytes, entry + 16))
        } else {
            (
                u64::from(u32_at(bytes, entry + 8, false)),
                u64::from(u32_at(bytes, entry + 12, false)),
            )
        };
        let end = u128::from(offset) + u128::from(size);
        let slice_bytes = usize::try_from(offset)
            .ok()
            .zip(usize::try_from(end).ok())
            .and_then(|(start, end)| bytes.get(start..end));
        let Some(slice_bytes) = slice_bytes else {
            return Err(CliError::new(format!(
                "{binary_name} is truncated: its {architecture} slice runs past the end of the file."
            )));
        };
        if !is_thin_mach_o(slice_bytes) {
            return Err(CliError::new(format!(
                "{binary_name} is corrupt: its {architecture} slice is not a Mach-O file."
            )));
        }
        let slice = Slice {
            bytes: slice_bytes,
            label: format!("{binary_name} ({architecture})"),
            whole: "its slice",
        };
        files.extend(read_slice(&slice, binary_name)?);
    }
    Ok(files)
}

/// One thin Mach-O file, or one slice of a universal one. `None` when it has no UUID or no
/// `__TEXT` segment: nothing can be looked up in it.
fn read_slice(slice: &Slice<'_>, binary_name: &str) -> Result<Option<AppleSymbolFile>, CliError> {
    let bytes = slice.bytes;
    let magic = u32_at(bytes, 0, true);
    let is64 = magic == MH_MAGIC_64 || magic == MH_CIGAM_64;
    let little_endian = magic == MH_MAGIC || magic == MH_MAGIC_64;
    let header_size = if is64 {
        MACH_HEADER_64_SIZE
    } else {
        MACH_HEADER_SIZE
    };

    if bytes.len() < header_size {
        return Err(slice.truncated(&format!("{} ends inside its Mach-O header", slice.whole)));
    }

    let cpu_type = u32_at(bytes, 4, little_endian);
    let cpu_subtype = u32_at(bytes, 8, little_endian);
    let command_count = u32_at(bytes, 16, little_endian);
    let command_bytes = u32_at(bytes, 20, little_endian);

    if command_count > MAX_LOAD_COMMANDS {
        return Err(slice.corrupt(&format!(
            "it lists {command_count} load commands, more than the {MAX_LOAD_COMMANDS} OneUptime reads"
        )));
    }
    if command_bytes > MAX_LOAD_COMMAND_BYTES {
        return Err(slice.corrupt(&format!(
            "its load commands take {command_bytes} bytes, more than the {MAX_LOAD_COMMAND_BYTES} OneUptime reads"
        )));
    }
    let commands_end = header_size as u64 + u64::from(command_bytes);
    if commands_end > byte_len(bytes) {
        return Err(slice.truncated(&format!(
            "its load commands run past the end of {}",
            slice.whole
        )));
    }
    if u64::from(command_count) * u64::from(LOAD_COMMAND_SIZE) > u64::from(command_bytes) {
        return Err(slice.corrupt(&format!(
            "it lists {command_count} load commands in {command_bytes} bytes, too few to hold them"
        )));
    }

    let mut sections = Vec::new();
    let mut uuid: Option<String> = None;
    let mut text_base: Option<Address> = None;
    let mut symbol_table: Option<SymbolTable> = None;
    let mut offset = header_size as u64;

    for index in 0..command_count {
        let place = format!("load command {} of {command_count}", index + 1);
        if offset + u64::from(LOAD_COMMAND_SIZE) > commands_end {
            return Err(slice.corrupt(&format!("{place} runs past the end of its load commands")));
        }
        let command = u32_at(bytes, offset, little_endian);
        let command_size = u32_at(bytes, offset + 4, little_endian);
        if command_size < LOAD_COMMAND_SIZE {
            return Err(slice.corrupt(&format!(
                "{place} says it is {command_size} bytes long, too short for a load command"
            )));
        }
        if offset + u64::from(command_size) > commands_end {
            return Err(slice.corrupt(&format!("{place} runs past the end of its load commands")));
        }

        match command {
            LC_UUID => {
                if command_size < UUID_COMMAND_SIZE {
                    return Err(slice.corrupt(&format!(
                        "its UUID load command is {command_size} bytes long, too short for a UUID"
                    )));
                }
                if uuid.is_none() {
                    uuid = Some(debug_id(word(bytes, offset + 8)));
                }
            }
            LC_SEGMENT | LC_SEGMENT_64 => {
                let segment = Segment {
                    slice,
                    offset,
                    command_size,
                    is64: command == LC_SEGMENT_64,
                    little_endian,
                };
                let segment_base = segment.read(&mut sections)?;
                text_base = text_base.or(segment_base);
            }
            LC_SYMTAB => {
                if command_size < SYMTAB_COMMAND_SIZE {
                    return Err(slice.corrupt(&format!(
                        "its symbol table load command is {command_size} bytes long, too short for one"
                    )));
                }
                symbol_table = symbol_table.or(Some(SymbolTable {
                    symbols_offset: u32_at(bytes, offset + 8, little_endian),
                    symbol_count: u32_at(bytes, offset + 12, little_endian),
                    strings_offset: u32_at(bytes, offset + 16, little_endian),
                    strings_size: u32_at(bytes, offset + 20, little_endian),
                }));
            }
            _ => {}
        }
        offset += u64::from(command_size);
    }

    let (Some(debug_id), Some(text_base)) = (uuid, text_base) else {
        return Ok(None);
    };
    let text_end_offset = text_end_offset(&sections, text_base);
    let symbols = match symbol_table {
        Some(table) => SymbolReader {
            slice,
            table,
            is64,
            little_endian,
            text_base,
            text_end_offset,
        }
        .read(&sections)?,
        None => Vec::new(),
    };

    Ok(Some(AppleSymbolFile {
        debug_id,
        architecture: architecture_name(cpu_type, cpu_subtype),
        binary_name: binary_name.to_string(),
        symbols,
        // A whole number from 0 to 2^53: text_end_offset keeps no other.
        text_end_offset: text_end_offset as u64,
    }))
}

/// A segment load command.
struct Segment<'a, 'b> {
    slice: &'a Slice<'b>,
    offset: u64,
    command_size: u32,
    is64: bool,
    little_endian: bool,
}

impl Segment<'_, '_> {
    /// Adds the segment's sections to `sections`, in load command order, and returns its
    /// vmaddr when it is `__TEXT`.
    fn read(&self, sections: &mut Vec<Section>) -> Result<Option<Address>, CliError> {
        let Self {
            slice,
            offset,
            command_size,
            is64,
            little_endian,
        } = *self;
        let bytes = slice.bytes;
        let (header_size, section_size) = if is64 {
            (SEGMENT_COMMAND_64_SIZE, SECTION_64_SIZE)
        } else {
            (SEGMENT_COMMAND_SIZE, SECTION_SIZE)
        };

        if command_size < header_size {
            return Err(slice.corrupt(&format!(
                "a segment load command is {command_size} bytes long, too short for a segment"
            )));
        }

        let name = fixed_name(bytes, offset + 8);
        let section_count = u32_at(bytes, offset + if is64 { 64 } else { 48 }, little_endian);
        if u64::from(header_size) + u64::from(section_count) * u64::from(section_size)
            > u64::from(command_size)
        {
            return Err(slice.corrupt(&format!(
                "its segment {name} lists {section_count} sections, more than its load command holds"
            )));
        }

        for index in 0..u64::from(section_count) {
            let section = offset + u64::from(header_size) + index * u64::from(section_size);
            let flags = u32_at(bytes, section + if is64 { 64 } else { 56 }, little_endian);
            sections.push(Section {
                address: if is64 {
                    address_at(bytes, section + 32, little_endian)
                } else {
                    Address::low(u32_at(bytes, section + 32, little_endian))
                },
                size: if is64 {
                    address_at(bytes, section + 40, little_endian)
                } else {
                    Address::low(u32_at(bytes, section + 36, little_endian))
                },
                holds_instructions: flags & S_ATTR_PURE_INSTRUCTIONS != 0
                    || flags & S_ATTR_SOME_INSTRUCTIONS != 0,
            });
        }

        if name != "__TEXT" {
            return Ok(None);
        }
        Ok(Some(if is64 {
            address_at(bytes, offset + 24, little_endian)
        } else {
            Address::low(u32_at(bytes, offset + 24, little_endian))
        }))
    }
}

/// A binary's UUID as OneUptime stores and looks it up (`normalizeAppleDebugId`): upper case,
/// dashed as 8-4-4-4-12.
fn debug_id(uuid: [u8; UUID_SIZE]) -> String {
    let hex: String = uuid.iter().map(|byte| format!("{byte:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// A segment's or section's name: up to 16 bytes, NUL-padded, each byte a character.
fn fixed_name(bytes: &[u8], offset: u64) -> String {
    let name: [u8; SEGMENT_NAME_SIZE] = word(bytes, offset);
    name.iter()
        .take_while(|&&byte| byte != 0)
        .copied()
        .map(char::from)
        .collect()
}

/// The end of the last section of instructions, from the `__TEXT` base, computed as
/// `MachOSymbols.ts` computes it with doubles; an end that is not a safe integer is passed over.
fn text_end_offset(sections: &[Section], text_base: Address) -> f64 {
    let mut text_end_offset = 0.0;
    for section in sections.iter().filter(|section| section.holds_instructions) {
        let end = distance(text_base, section.address)
            + f64::from(section.size.high) * TWO_TO_THE_32
            + f64::from(section.size.low);
        // A sum of whole numbers is whole: only its size can make it unsafe.
        if end.abs() <= MAX_SAFE_INTEGER && end > text_end_offset {
            text_end_offset = end;
        }
    }
    text_end_offset
}

/// The function symbols of one symbol table.
struct SymbolReader<'a, 'b> {
    slice: &'a Slice<'b>,
    table: SymbolTable,
    is64: bool,
    little_endian: bool,
    text_base: Address,
    text_end_offset: f64,
}

impl SymbolReader<'_, '_> {
    /// The function symbols of the symbol table: defined in a section of instructions, not
    /// debugging (STAB) entries, inside the code, and named. Sorted by offset, one name per
    /// offset (an external symbol's, else the first in the table), and at most
    /// [`MAX_APPLE_SYMBOLS`] of them.
    fn read(&self, sections: &[Section]) -> Result<Vec<AppleSymbol>, CliError> {
        let slice = self.slice;
        let bytes = slice.bytes;
        let table = self.table;
        let entry_size = if self.is64 { NLIST_64_SIZE } else { NLIST_SIZE };

        if table.symbol_count > MAX_SYMBOL_TABLE_ENTRIES {
            return Err(slice.corrupt(&format!(
                "its symbol table lists {} symbols, more than the {MAX_SYMBOL_TABLE_ENTRIES} OneUptime reads",
                table.symbol_count
            )));
        }
        if u64::from(table.symbols_offset) + u64::from(table.symbol_count) * entry_size
            > byte_len(bytes)
        {
            return Err(slice.truncated(&format!(
                "its symbol table runs past the end of {}",
                slice.whole
            )));
        }
        if u64::from(table.strings_offset) + u64::from(table.strings_size) > byte_len(bytes) {
            return Err(slice.truncated(&format!(
                "its string table runs past the end of {}",
                slice.whole
            )));
        }

        // Which section numbers (n_sect) hold instructions.
        let mut instruction_sections = [false; MAX_SECTION_NUMBER + 1];
        for (number, section) in instruction_sections.iter_mut().skip(1).zip(sections.iter()) {
            *number = section.holds_instructions;
        }

        let mut candidates = Vec::new();
        for index in 0..table.symbol_count {
            let entry = u64::from(table.symbols_offset) + u64::from(index) * entry_size;
            let kind = u8_at(bytes, entry + 4);
            if kind & N_STAB != 0 || kind & N_TYPE != N_SECT {
                continue;
            }
            if !instruction_sections[usize::from(u8_at(bytes, entry + 5))] {
                continue;
            }
            let value = if self.is64 {
                address_at(bytes, entry + 8, self.little_endian)
            } else {
                Address::low(u32_at(bytes, entry + 8, self.little_endian))
            };
            let offset = distance(self.text_base, value);
            if offset < 0.0 || offset >= self.text_end_offset {
                continue;
            }
            let string_index = u32_at(bytes, entry, self.little_endian);
            if !has_name(bytes, table, string_index) {
                continue;
            }
            candidates.push(Candidate {
                // A whole number from 0 to below 2^53: inside the code.
                offset: offset as u64,
                string_index,
                is_external: kind & N_EXT != 0,
                table_index: index as usize,
            });
        }
        candidates.sort_by_key(|candidate| (candidate.offset, candidate.table_index));

        let mut names = SymbolNames::new(slice, table);
        candidates
            .chunk_by(|a, b| a.offset == b.offset)
            .take(MAX_APPLE_SYMBOLS)
            // The first external symbol at this offset, else the first of all.
            .filter_map(|group| group.iter().find(|c| c.is_external).or(group.first()))
            .map(|chosen| {
                Ok(AppleSymbol {
                    offset: chosen.offset,
                    name: names.read(chosen.string_index)?,
                })
            })
            .collect()
    }
}

/// Whether `n_strx` names something once its leading underscore is gone: 0 is the empty name,
/// and an index past the string table names nothing.
fn has_name(bytes: &[u8], table: SymbolTable, string_index: u32) -> bool {
    if string_index == 0 || string_index >= table.strings_size {
        return false;
    }
    let start = u64::from(table.strings_offset) + u64::from(string_index);
    let first = u8_at(bytes, start);
    if first == 0 {
        return false;
    }
    !(first == UNDERSCORE
        && (string_index + 1 >= table.strings_size || u8_at(bytes, start + 1) == 0))
}

/// Names read from the string table, each `n_strx` once. Real tables never overlap their
/// names, so names that add up to more than twice the table are a crafted file, refused
/// before it can fill the memory.
struct SymbolNames<'a, 'b> {
    slice: &'a Slice<'b>,
    strings_offset: u64,
    strings_end: u64,
    budget: u64,
    bytes_read: u64,
    cache: HashMap<u32, String>,
}

impl<'a, 'b> SymbolNames<'a, 'b> {
    fn new(slice: &'a Slice<'b>, table: SymbolTable) -> Self {
        let strings_offset = u64::from(table.strings_offset);
        Self {
            slice,
            strings_offset,
            strings_end: strings_offset + u64::from(table.strings_size),
            budget: u64::from(table.strings_size) * 2 + MAX_NAME_BYTES,
            bytes_read: 0,
            cache: HashMap::new(),
        }
    }

    fn read(&mut self, string_index: u32) -> Result<String, CliError> {
        if let Some(name) = self.cache.get(&string_index) {
            return Ok(name.clone());
        }
        let bytes = self.slice.bytes;
        let mut start = self.strings_offset + u64::from(string_index);
        // C puts an underscore before every name; one is taken off.
        if u8_at(bytes, start) == UNDERSCORE {
            start += 1;
        }
        let limit = self.strings_end.min(start + MAX_NAME_BYTES);
        let mut end = start;
        while end < limit && u8_at(bytes, end) != 0 {
            end += 1;
        }

        self.bytes_read += end - start;
        if self.bytes_read > self.budget {
            return Err(self
                .slice
                .corrupt("its symbols' names add up to more than twice its string table"));
        }

        let text = usize::try_from(start)
            .ok()
            .zip(usize::try_from(end).ok())
            .and_then(|(start, end)| bytes.get(start..end))
            .unwrap_or_default();
        let name = truncate_utf16(&String::from_utf8_lossy(text), MAX_APPLE_SYMBOL_NAME_LENGTH);
        self.cache.insert(string_index, name.clone());
        Ok(name)
    }
}

/// The first `max` UTF-16 code units of `text`, as JavaScript's `slice` counts them, less the
/// first half of a surrogate pair the cut would split.
pub(super) fn truncate_utf16(text: &str, max: usize) -> String {
    let mut units = 0;
    for (at, character) in text.char_indices() {
        units += character.len_utf16();
        if units > max {
            return text[..at].to_string();
        }
    }
    text.to_string()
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
