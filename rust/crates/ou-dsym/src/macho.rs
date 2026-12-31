//! Untrusted Apple Mach-O symbol table reader matching Node's `MachOSymbols.ts` (#9922, #13881).
//!
//! Reads thin (32-bit and 64-bit, little- and big-endian) and universal (fat
//! and fat64) Mach-O files: extracts `LC_UUID`, `__TEXT` load base, instruction
//! sections, and function symbols from `LC_SYMTAB`, bounding every count and
//! checking every offset against the input slice before reading.

use crate::{AppleSymbol, AppleSymbolFile, MAX_APPLE_SYMBOLS, MAX_APPLE_SYMBOL_NAME_LENGTH};
use std::collections::HashMap;

const MH_MAGIC: u32 = 0xfeed_face;
const MH_CIGAM: u32 = 0xcefa_edfe;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_CIGAM_64: u32 = 0xcffa_edfe;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;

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

const MAX_SECTION_NUMBER: usize = 255;

const CPU_TYPE_X86: u32 = 7;
const CPU_TYPE_ARM: u32 = 12;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_TYPE_ARM64_32: u32 = 0x0200_000c;
const CPU_SUBTYPE_MASK: u32 = 0x00ff_ffff;
const CPU_SUBTYPE_ARM64E: u32 = 2;
const CPU_SUBTYPE_X86_64_H: u32 = 8;

const MAX_LOAD_COMMANDS: u32 = 65_536;
const MAX_LOAD_COMMAND_BYTES: u32 = 64 * 1024 * 1024;
const MAX_SYMBOL_TABLE_ENTRIES: u32 = 16 * 1024 * 1024;
const MAX_NAME_BYTES: u64 = (MAX_APPLE_SYMBOL_NAME_LENGTH * 4) as u64;
const UNDERSCORE: u8 = 0x5f;

const TWO_TO_THE_32: f64 = 4_294_967_296.0;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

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

struct Slice<'a> {
    bytes: &'a [u8],
    label: String,
    whole: &'static str,
}

impl Slice<'_> {
    fn truncated(&self, what: &str) -> String {
        format!("{} is truncated: {what}.", self.label)
    }

    fn corrupt(&self, what: &str) -> String {
        format!("{} is corrupt: {what}.", self.label)
    }
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    offset: u64,
    string_index: u32,
    is_external: bool,
    table_index: usize,
}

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

/// Returns whether `bytes` start like a thin or universal Mach-O file.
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

/// Reads every slice of a thin or universal Mach-O file that has both a UUID and a `__TEXT` segment.
pub fn read_mach_o_symbol_files(
    bytes: &[u8],
    binary_name: &str,
) -> Result<Vec<AppleSymbolFile>, String> {
    if !is_mach_o_file(bytes) {
        return Err(format!("{binary_name} is not a Mach-O file."));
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
) -> Result<Vec<AppleSymbolFile>, String> {
    if bytes.len() < FAT_HEADER_SIZE {
        return Err(format!(
            "{binary_name} is truncated: the file ends inside its universal header."
        ));
    }
    let count = u32_at(bytes, 4, false) as usize;
    let entry_size = if is64 {
        FAT_ARCH_64_SIZE
    } else {
        FAT_ARCH_SIZE
    };
    if FAT_HEADER_SIZE + count * entry_size > bytes.len() {
        return Err(format!(
            "{binary_name} is truncated: the file ends inside its list of architectures."
        ));
    }

    let mut files = Vec::new();
    let mut slice_ranges: Vec<(u64, u64)> = Vec::with_capacity(count);
    let mut name_bytes: u64 = 0;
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
            return Err(format!(
                "{binary_name} is truncated: its {architecture} slice runs past the end of the file."
            ));
        };
        let end_u64 = offset.saturating_add(size);
        if slice_ranges
            .iter()
            .any(|&(prev_start, prev_end)| offset < prev_end && prev_start < end_u64)
        {
            return Err(format!(
                "{binary_name} is corrupt: its {architecture} slice overlaps another architecture slice."
            ));
        }
        slice_ranges.push((offset, end_u64));
        if !is_thin_mach_o(slice_bytes) {
            return Err(format!(
                "{binary_name} is corrupt: its {architecture} slice is not a Mach-O file."
            ));
        }
        let slice = Slice {
            bytes: slice_bytes,
            label: format!("{binary_name} ({architecture})"),
            whole: "its slice",
        };
        if let Some(parsed) = read_slice(&slice, binary_name)? {
            let names = parsed.symbols.iter().map(|symbol| symbol.name.len() as u64);
            name_bytes = name_bytes.saturating_add(names.sum());
            if name_bytes > max_decoded_name_bytes(bytes.len()) {
                return Err(format!(
                    "{binary_name} is corrupt: its symbols' names add up to more than twice its size."
                ));
            }
            files.push(parsed);
        }
    }
    Ok(files)
}

fn read_slice(slice: &Slice<'_>, binary_name: &str) -> Result<Option<AppleSymbolFile>, String> {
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
        text_end_offset: text_end_offset as u64,
    }))
}

struct Segment<'a, 'b> {
    slice: &'a Slice<'b>,
    offset: u64,
    command_size: u32,
    is64: bool,
    little_endian: bool,
}

impl Segment<'_, '_> {
    fn read(&self, sections: &mut Vec<Section>) -> Result<Option<Address>, String> {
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

fn fixed_name(bytes: &[u8], offset: u64) -> String {
    let name: [u8; SEGMENT_NAME_SIZE] = word(bytes, offset);
    name.iter()
        .take_while(|&&byte| byte != 0)
        .copied()
        .map(char::from)
        .collect()
}

fn text_end_offset(sections: &[Section], text_base: Address) -> f64 {
    let mut text_end_offset = 0.0;
    for section in sections.iter().filter(|section| section.holds_instructions) {
        let end = distance(text_base, section.address)
            + f64::from(section.size.high) * TWO_TO_THE_32
            + f64::from(section.size.low);
        if end.abs() <= MAX_SAFE_INTEGER && end > text_end_offset {
            text_end_offset = end;
        }
    }
    text_end_offset
}

struct SymbolReader<'a, 'b> {
    slice: &'a Slice<'b>,
    table: SymbolTable,
    is64: bool,
    little_endian: bool,
    text_base: Address,
    text_end_offset: f64,
}

impl SymbolReader<'_, '_> {
    fn read(&self, sections: &[Section]) -> Result<Vec<AppleSymbol>, String> {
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

struct SymbolNames<'a, 'b> {
    slice: &'a Slice<'b>,
    strings_offset: u64,
    strings_end: u64,
    /// How much may be read from the string table, each name once.
    budget: u64,
    bytes_read: u64,
    bytes_given: u64,
    cache: HashMap<u32, String>,
}

/// How much the names of a file's symbols may take altogether, those that many symbols share
/// counted for each of them: this, or twice the file, whichever is more. The largest apps have
/// names of hundreds of megabytes, and a small file cannot make names without end.
const DECODED_NAME_BYTES_OF_ANY_FILE: u64 = 64 * 1024 * 1024;

fn max_decoded_name_bytes(file_bytes: usize) -> u64 {
    (file_bytes as u64)
        .saturating_mul(2)
        .max(DECODED_NAME_BYTES_OF_ANY_FILE)
}

impl<'a, 'b> SymbolNames<'a, 'b> {
    fn new(slice: &'a Slice<'b>, table: SymbolTable) -> Self {
        let strings_offset = u64::from(table.strings_offset);
        let budget = u64::from(table.strings_size) * 2 + MAX_NAME_BYTES;
        Self {
            slice,
            strings_offset,
            strings_end: strings_offset + u64::from(table.strings_size),
            budget,
            bytes_read: 0,
            bytes_given: 0,
            cache: HashMap::new(),
        }
    }

    fn read(&mut self, string_index: u32) -> Result<String, String> {
        if let Some(name) = self.cache.get(&string_index) {
            self.bytes_given = self.bytes_given.saturating_add(name.len() as u64);
            if self.bytes_given > max_decoded_name_bytes(self.slice.bytes.len()) {
                return Err(self
                    .slice
                    .corrupt("its symbols share names that add up to more than twice its size"));
            }
            return Ok(name.clone());
        }
        let bytes = self.slice.bytes;
        let mut start = self.strings_offset + u64::from(string_index);
        if u8_at(bytes, start) == UNDERSCORE {
            start += 1;
        }
        let limit = self.strings_end.min(start + MAX_NAME_BYTES);
        let mut end = start;
        while end < limit && u8_at(bytes, end) != 0 {
            end += 1;
        }

        self.bytes_read = self.bytes_read.saturating_add(end - start);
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

/// Returns the first `max` UTF-16 code units of `text`, matching JavaScript's `slice` without
/// splitting a surrogate pair.
pub fn truncate_utf16(text: &str, max: usize) -> String {
    ou_config::js::utf16_prefix(text, max).to_string()
}
