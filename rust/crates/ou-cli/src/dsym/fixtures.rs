//! Mach-O files and zips for the dSYM tests, laid out as `MachOFixtures.ts` lays them out.

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

/// `MyApp`'s UUID.
pub(crate) const APP_UUID: &str = "70B89F27-1634-3580-A695-57CDB41D7743";
/// `CartKit`'s UUID.
pub(crate) const FRAMEWORK_UUID: &str = "0B6C4E10-2B5A-3D0E-9F21-5C7A0E3B9D44";

pub(crate) const CPU_TYPE_ARM64: u32 = 0x0100_000c;
pub(crate) const CPU_TYPE_X86_64: u32 = 0x0100_0007;
pub(crate) const PURE_INSTRUCTIONS: u32 = 0x8000_0400;
pub(crate) const N_SECT: u8 = 0x0e;
pub(crate) const N_EXT: u8 = 0x01;
/// Where `MyApp`'s `__TEXT` is loaded.
pub(crate) const TEXT_BASE: u64 = 0x1_0000_0000;

/// The bytes of a UUID written as `normalizeAppleDebugId` writes it.
pub(crate) fn uuid_bytes(uuid: &str) -> [u8; 16] {
    let hex: Vec<u8> = uuid.bytes().filter(|byte| *byte != b'-').collect();
    let mut bytes = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&hex[index * 2..index * 2 + 2]).unwrap_or("00");
        *byte = u8::from_str_radix(pair, 16).unwrap_or_default();
    }
    bytes
}

/// A section of a fixture's segment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SectionSpec {
    pub(crate) address: u64,
    pub(crate) size: u64,
    pub(crate) flags: u32,
}

/// A segment load command of a fixture.
#[derive(Debug, Clone)]
pub(crate) struct SegmentSpec {
    pub(crate) name: &'static str,
    pub(crate) address: u64,
    pub(crate) sections: Vec<SectionSpec>,
}

/// A symbol table entry of a fixture: its name is written to the string table unless
/// `string_index` points elsewhere.
#[derive(Debug, Clone)]
pub(crate) struct SymbolSpec {
    pub(crate) name: Vec<u8>,
    pub(crate) kind: u8,
    pub(crate) section: u8,
    pub(crate) value: u64,
    pub(crate) string_index: Option<u32>,
}

impl SymbolSpec {
    /// A function defined in section 1, external or not.
    pub(crate) fn function(name: &str, value: u64, external: bool) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            kind: N_SECT | if external { N_EXT } else { 0 },
            section: 1,
            value,
            string_index: None,
        }
    }
}

/// A thin Mach-O file: its header, an `LC_UUID`, its segments, then an `LC_SYMTAB` whose
/// symbol and string tables follow the load commands.
#[derive(Debug, Clone)]
pub(crate) struct MachO {
    pub(crate) is64: bool,
    pub(crate) little_endian: bool,
    pub(crate) cpu_type: u32,
    pub(crate) cpu_subtype: u32,
    pub(crate) uuid: Option<[u8; 16]>,
    pub(crate) segments: Vec<SegmentSpec>,
    pub(crate) symbols: Option<Vec<SymbolSpec>>,
}

impl MachO {
    /// The same file with `__TEXT` loaded at `base`: every address moves with it.
    pub(crate) fn rebased(mut self, base: u64) -> Self {
        let shift = |address: u64| address.wrapping_sub(TEXT_BASE).wrapping_add(base);
        for segment in &mut self.segments {
            segment.address = shift(segment.address);
            for section in &mut segment.sections {
                section.address = shift(section.address);
            }
        }
        for symbol in self.symbols.iter_mut().flatten() {
            symbol.value = shift(symbol.value);
        }
        self
    }

    /// `MyApp` for arm64: `main`, `helper` and a Swift function in `__text`, a string in
    /// `__cstring`.
    pub(crate) fn app() -> Self {
        Self::with_uuid(APP_UUID)
    }

    pub(crate) fn with_uuid(uuid: &str) -> Self {
        Self {
            is64: true,
            little_endian: true,
            cpu_type: CPU_TYPE_ARM64,
            cpu_subtype: 0,
            uuid: Some(uuid_bytes(uuid)),
            segments: vec![SegmentSpec {
                name: "__TEXT",
                address: TEXT_BASE,
                sections: vec![
                    SectionSpec {
                        address: TEXT_BASE + 0x4000,
                        size: 0x100,
                        flags: PURE_INSTRUCTIONS,
                    },
                    SectionSpec {
                        address: TEXT_BASE + 0x4100,
                        size: 0x40,
                        flags: 0,
                    },
                ],
            }],
            symbols: Some(vec![
                SymbolSpec::function("_main", TEXT_BASE + 0x4000, true),
                SymbolSpec::function("_helper", TEXT_BASE + 0x4020, false),
                SymbolSpec::function("_$s5MyApp4mainyyF", TEXT_BASE + 0x4040, true),
            ]),
        }
    }

    /// The header's size.
    pub(crate) fn header_size(&self) -> usize {
        if self.is64 {
            32
        } else {
            28
        }
    }

    /// The offset of the first segment load command (after the UUID's, when there is one).
    pub(crate) fn first_segment_offset(&self) -> usize {
        self.header_size() + if self.uuid.is_some() { 24 } else { 0 }
    }

    /// The offset of the `LC_SYMTAB` load command.
    pub(crate) fn symtab_offset(&self) -> usize {
        self.first_segment_offset()
            + self
                .segments
                .iter()
                .map(|segment| self.segment_size(segment))
                .sum::<usize>()
    }

    fn segment_size(&self, segment: &SegmentSpec) -> usize {
        if self.is64 {
            72 + 80 * segment.sections.len()
        } else {
            56 + 68 * segment.sections.len()
        }
    }

    pub(crate) fn build(&self) -> Vec<u8> {
        let mut out = Writer {
            bytes: Vec::new(),
            little_endian: self.little_endian,
        };
        let command_count = u32::from(self.uuid.is_some())
            + self.segments.len() as u32
            + u32::from(self.symbols.is_some());
        let commands_size =
            self.symtab_offset() - self.header_size() + if self.symbols.is_some() { 24 } else { 0 };

        out.u32(if self.is64 { 0xfeed_facf } else { 0xfeed_face });
        out.u32(self.cpu_type);
        out.u32(self.cpu_subtype);
        out.u32(0xa); // MH_DSYM
        out.u32(command_count);
        out.u32(commands_size as u32);
        out.u32(0);
        if self.is64 {
            out.u32(0);
        }

        if let Some(uuid) = self.uuid {
            out.u32(0x1b);
            out.u32(24);
            out.bytes.extend_from_slice(&uuid);
        }
        for segment in &self.segments {
            out.u32(if self.is64 { 0x19 } else { 0x1 });
            out.u32(self.segment_size(segment) as u32);
            out.name(segment.name);
            out.address(self.is64, segment.address);
            out.address(self.is64, 0x1_0000); // vmsize
            out.address(self.is64, 0); // fileoff
            out.address(self.is64, 0); // filesize
            out.u32(5);
            out.u32(5);
            out.u32(segment.sections.len() as u32);
            out.u32(0);
            for (index, section) in segment.sections.iter().enumerate() {
                out.name(&format!("__s{index}"));
                out.name(segment.name);
                out.address(self.is64, section.address);
                out.address(self.is64, section.size);
                // offset, align, reloff, nreloc; flags; reserved1, reserved2 (and reserved3).
                for _ in 0..4 {
                    out.u32(0);
                }
                out.u32(section.flags);
                for _ in 0..if self.is64 { 3 } else { 2 } {
                    out.u32(0);
                }
            }
        }

        if let Some(symbols) = &self.symbols {
            let entry_size = if self.is64 { 16 } else { 12 };
            let symbols_offset = self.symtab_offset() + 24;
            let strings_offset = symbols_offset + entry_size * symbols.len();
            let mut strings = vec![0_u8];
            let mut indexes = Vec::new();
            for symbol in symbols {
                indexes.push(symbol.string_index.unwrap_or(strings.len() as u32));
                strings.extend_from_slice(&symbol.name);
                strings.push(0);
            }
            out.u32(0x2);
            out.u32(24);
            out.u32(symbols_offset as u32);
            out.u32(symbols.len() as u32);
            out.u32(strings_offset as u32);
            out.u32(strings.len() as u32);
            for (symbol, index) in symbols.iter().zip(indexes) {
                out.u32(index);
                out.bytes.push(symbol.kind);
                out.bytes.push(symbol.section);
                out.u16(0);
                out.address(self.is64, symbol.value);
            }
            out.bytes.extend_from_slice(&strings);
        }
        out.bytes
    }
}

struct Writer {
    bytes: Vec<u8>,
    little_endian: bool,
}

impl Writer {
    fn u16(&mut self, value: u16) {
        let bytes = if self.little_endian {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        };
        self.bytes.extend_from_slice(&bytes);
    }

    fn u32(&mut self, value: u32) {
        let bytes = if self.little_endian {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        };
        self.bytes.extend_from_slice(&bytes);
    }

    fn address(&mut self, is64: bool, value: u64) {
        if !is64 {
            self.u32(value as u32);
        } else if self.little_endian {
            self.bytes.extend_from_slice(&value.to_le_bytes());
        } else {
            self.bytes.extend_from_slice(&value.to_be_bytes());
        }
    }

    fn name(&mut self, name: &str) {
        let mut field = [0_u8; 16];
        for (slot, byte) in field.iter_mut().zip(name.bytes()) {
            *slot = byte;
        }
        self.bytes.extend_from_slice(&field);
    }
}

/// A universal file holding the slices, each `(cputype, cpusubtype, bytes)`, at 16-byte
/// boundaries after its list of architectures.
pub(crate) fn universal(slices: &[(u32, u32, Vec<u8>)], is64: bool) -> Vec<u8> {
    let entry_size = if is64 { 32 } else { 20 };
    let mut offset = (8 + entry_size * slices.len()).next_multiple_of(16);
    let mut out = Vec::new();
    out.extend_from_slice(&(if is64 { 0xcafe_babf_u32 } else { 0xcafe_babe }).to_be_bytes());
    out.extend_from_slice(&(slices.len() as u32).to_be_bytes());
    let mut placed = Vec::new();
    for (cpu_type, cpu_subtype, bytes) in slices {
        out.extend_from_slice(&cpu_type.to_be_bytes());
        out.extend_from_slice(&cpu_subtype.to_be_bytes());
        if is64 {
            out.extend_from_slice(&(offset as u64).to_be_bytes());
            out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
            out.extend_from_slice(&4_u32.to_be_bytes());
            out.extend_from_slice(&0_u32.to_be_bytes());
        } else {
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            out.extend_from_slice(&4_u32.to_be_bytes());
        }
        placed.push((offset, bytes));
        offset = (offset + bytes.len()).next_multiple_of(16);
    }
    for (at, bytes) in placed {
        out.resize(at, 0);
        out.extend_from_slice(bytes);
    }
    out
}

/// A file of a fixture zip.
#[derive(Debug, Clone)]
pub(crate) struct ZipFile {
    pub(crate) name: Vec<u8>,
    pub(crate) data: Vec<u8>,
    pub(crate) deflated: bool,
    pub(crate) flags: u16,
    /// Its sizes and offset in a ZIP64 extra field, the central directory saying 0xffffffff.
    pub(crate) zip64: bool,
    /// Extra fields its central directory entry holds before the ZIP64 one.
    pub(crate) extra: Vec<u8>,
}

impl ZipFile {
    pub(crate) fn stored(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            data: data.to_vec(),
            deflated: false,
            flags: 0,
            zip64: false,
            extra: Vec::new(),
        }
    }

    pub(crate) fn deflated(name: &str, data: &[u8]) -> Self {
        Self {
            deflated: true,
            ..Self::stored(name, data)
        }
    }
}

/// Raw deflate of `data`.
pub(crate) fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    let written = encoder.write_all(data);
    written.and_then(|()| encoder.finish()).unwrap_or_default()
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    crc.sum()
}

/// A zip of the files, its end of central directory record followed by `comment`, and in
/// front of it a ZIP64 end record and locator when `zip64_end` is set.
pub(crate) fn zip(files: &[ZipFile], comment: &[u8], zip64_end: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for file in files {
        let local_offset = out.len();
        let body = if file.deflated {
            deflate(&file.data)
        } else {
            file.data.clone()
        };
        let method: u16 = if file.deflated { 8 } else { 0 };
        let crc = crc32(&file.data);
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&file.flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // time, date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(file.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(file.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&file.name);
        out.extend_from_slice(&body);

        let mut extra = file.extra.clone();
        let (compressed, uncompressed, offset) = if file.zip64 {
            extra.extend_from_slice(&1_u16.to_le_bytes());
            extra.extend_from_slice(&24_u16.to_le_bytes());
            extra.extend_from_slice(&(file.data.len() as u64).to_le_bytes());
            extra.extend_from_slice(&(body.len() as u64).to_le_bytes());
            extra.extend_from_slice(&(local_offset as u64).to_le_bytes());
            (u32::MAX, u32::MAX, u32::MAX)
        } else {
            (
                body.len() as u32,
                file.data.len() as u32,
                local_offset as u32,
            )
        };
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&45_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&file.flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&compressed.to_le_bytes());
        central.extend_from_slice(&uncompressed.to_le_bytes());
        central.extend_from_slice(&(file.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes()); // comment
        central.extend_from_slice(&[0; 8]); // disk, attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(&file.name);
        central.extend_from_slice(&extra);
    }
    let directory_offset = out.len();
    out.extend_from_slice(&central);
    let count = files.len();
    if zip64_end {
        let zip64_end_offset = out.len();
        out.extend_from_slice(&0x0606_4b50_u32.to_le_bytes());
        out.extend_from_slice(&44_u64.to_le_bytes());
        out.extend_from_slice(&[45, 0, 45, 0]);
        out.extend_from_slice(&[0; 8]); // disks
        out.extend_from_slice(&(count as u64).to_le_bytes());
        out.extend_from_slice(&(count as u64).to_le_bytes());
        out.extend_from_slice(&(central.len() as u64).to_le_bytes());
        out.extend_from_slice(&(directory_offset as u64).to_le_bytes());
        out.extend_from_slice(&0x0706_4b50_u32.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&(zip64_end_offset as u64).to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
    }
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    let (short_count, size, offset) = if zip64_end {
        (u16::MAX, u32::MAX, u32::MAX)
    } else {
        (count as u16, central.len() as u32, directory_offset as u32)
    };
    out.extend_from_slice(&short_count.to_le_bytes());
    out.extend_from_slice(&short_count.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    out.extend_from_slice(comment);
    out
}
