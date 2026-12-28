//! Reads the pcap files a capture produces - the classic libpcap format tcpdump writes with
//! `-w`, which Wireshark opens as it is (Node's `Common/Server/Utils/PacketCapture/PcapFile.ts`):
//!
//! ```text
//! global header (24 bytes)   magic, version, time zone, snap length, link type
//! then, per packet:
//!   record header (16 bytes) seconds, microseconds (or nanoseconds),
//!                            captured length, original length
//!   the captured bytes       `captured length` of them
//! ```
//!
//! The magic number says the byte order the file was written in. The probe cuts a capture at
//! its size limit on a packet boundary ([`truncate`]), so the file it uploads always opens.

/// The global header's length.
pub const PCAP_GLOBAL_HEADER_LENGTH: usize = 24;
/// A record header's length.
pub const PCAP_RECORD_HEADER_LENGTH: usize = 16;

/// The largest packet a record may hold: libpcap's own snapshot maximum. A record that says it
/// holds more is not a packet but a corrupt file, and reading on from it would find garbage.
pub const PCAP_MAX_RECORD_LENGTH: usize = 262_144;

const MAGIC_MICROSECONDS: u32 = 0xa1b2_c3d4;
const MAGIC_NANOSECONDS: u32 = 0xa1b2_3c4d;
const MAGIC_MICROSECONDS_SWAPPED: u32 = 0xd4c3_b2a1;
const MAGIC_NANOSECONDS_SWAPPED: u32 = 0x4d3c_b2a1;

/// What a buffer holds (`PcapInspection`): what the tests read a capture file with.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcapInspection {
    /// Whether the buffer starts with a pcap global header.
    pub is_pcap: bool,
    /// Whole packets, counted from the start.
    pub packet_count: usize,
    /// Bytes up to the end of the last whole packet.
    pub whole_length: usize,
    /// The link type the file declares (1 is Ethernet, 113 Linux "any").
    pub link_type: Option<u32>,
}

/// A file cut at a whole packet (`PcapTruncation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcapTruncation {
    /// The bytes kept.
    pub buffer: Vec<u8>,
    /// The whole packets they hold.
    pub packet_count: usize,
}

/// The byte order a file's numbers are written in, from its magic number; `None` when the
/// buffer does not start with a pcap header.
fn byte_order(buffer: &[u8]) -> Option<bool> {
    let magic = read_u32(buffer, 0, true)?;
    if buffer.len() < PCAP_GLOBAL_HEADER_LENGTH {
        return None;
    }
    match magic {
        MAGIC_MICROSECONDS | MAGIC_NANOSECONDS => Some(true),
        MAGIC_MICROSECONDS_SWAPPED | MAGIC_NANOSECONDS_SWAPPED => Some(false),
        _ => None,
    }
}

fn read_u32(buffer: &[u8], offset: usize, little_endian: bool) -> Option<u32> {
    let bytes: [u8; 4] = buffer
        .get(offset..offset.checked_add(4)?)?
        .try_into()
        .ok()?;
    Some(if little_endian {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}

/// Whether `buffer` starts with a pcap global header (`PcapFile.isPcap`).
pub fn is_pcap(buffer: &[u8]) -> bool {
    byte_order(buffer).is_some()
}

/// Walks the records from the header, stopping at the first that does not fit - cut short,
/// past `max_bytes`, or saying it holds more than any packet can. Returns the end of the last
/// whole record and how many there were.
fn walk(buffer: &[u8], little_endian: bool, max_bytes: usize) -> (usize, usize) {
    let mut offset = PCAP_GLOBAL_HEADER_LENGTH;
    let mut packet_count = 0;
    while offset + PCAP_RECORD_HEADER_LENGTH <= buffer.len() {
        let Some(captured_length) = read_u32(buffer, offset + 8, little_endian) else {
            break;
        };
        let captured_length = captured_length as usize;
        if captured_length > PCAP_MAX_RECORD_LENGTH {
            break;
        }
        let record_end = offset + PCAP_RECORD_HEADER_LENGTH + captured_length;
        if record_end > buffer.len() || record_end > max_bytes {
            break;
        }
        offset = record_end;
        packet_count += 1;
    }
    (offset, packet_count)
}

/// The packets a buffer holds (`PcapFile.inspect`).
#[cfg(test)]
pub fn inspect(buffer: &[u8]) -> PcapInspection {
    let Some(little_endian) = byte_order(buffer) else {
        return PcapInspection {
            is_pcap: false,
            packet_count: 0,
            whole_length: 0,
            link_type: None,
        };
    };
    let (whole_length, packet_count) = walk(buffer, little_endian, usize::MAX);
    PcapInspection {
        is_pcap: true,
        packet_count,
        whole_length,
        link_type: read_u32(buffer, 20, little_endian),
    }
}

/// The file cut to at most `max_bytes`, at the end of the last whole packet that fits, so it
/// still opens in Wireshark - and with a half-written last record dropped even when it is under
/// the limit. A buffer that is not a pcap file comes back empty (`PcapFile.truncate`).
pub fn truncate(buffer: &[u8], max_bytes: usize) -> PcapTruncation {
    let Some(little_endian) = byte_order(buffer) else {
        return PcapTruncation {
            buffer: Vec::new(),
            packet_count: 0,
        };
    };
    if max_bytes < PCAP_GLOBAL_HEADER_LENGTH {
        return PcapTruncation {
            buffer: Vec::new(),
            packet_count: 0,
        };
    }
    let (end, packet_count) = walk(buffer, little_endian, max_bytes);
    PcapTruncation {
        buffer: buffer.get(..end).unwrap_or_default().to_vec(),
        packet_count,
    }
}

/// A pcap global header and `packets` records of `length` bytes each, written as tcpdump writes
/// them (little-endian microseconds), for tests.
#[cfg(test)]
pub(crate) fn sample(packets: usize, length: usize) -> Vec<u8> {
    let mut file = Vec::new();
    file.extend_from_slice(&MAGIC_MICROSECONDS.to_le_bytes());
    file.extend_from_slice(&2u16.to_le_bytes());
    file.extend_from_slice(&4u16.to_le_bytes());
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(&262_144u32.to_le_bytes());
    file.extend_from_slice(&1u32.to_le_bytes());
    for index in 0..packets {
        let length32 = u32::try_from(length).unwrap_or(u32::MAX);
        file.extend_from_slice(&(1_760_000_000u32 + index as u32).to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&length32.to_le_bytes());
        file.extend_from_slice(&length32.to_le_bytes());
        file.extend(std::iter::repeat_n((index & 0xff) as u8, length));
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_reads_back_with_its_packets_and_link_type() {
        let file = sample(3, 60);
        assert_eq!(
            inspect(&file),
            PcapInspection {
                is_pcap: true,
                packet_count: 3,
                whole_length: 24 + 3 * 76,
                link_type: Some(1),
            }
        );
    }

    #[test]
    fn either_byte_order_and_either_timestamp_resolution_is_a_pcap_file() {
        for magic in [
            MAGIC_MICROSECONDS,
            MAGIC_NANOSECONDS,
            MAGIC_MICROSECONDS_SWAPPED,
            MAGIC_NANOSECONDS_SWAPPED,
        ] {
            let mut header = magic.to_le_bytes().to_vec();
            header.resize(24, 0);
            assert!(is_pcap(&header), "{magic:x} was not read as pcap");
        }
        let mut big_endian = MAGIC_MICROSECONDS.to_be_bytes().to_vec();
        big_endian.resize(24, 0);
        big_endian.extend_from_slice(&[0; 8]);
        big_endian.extend_from_slice(&4u32.to_be_bytes());
        big_endian.extend_from_slice(&4u32.to_be_bytes());
        big_endian.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(inspect(&big_endian).packet_count, 1);
        assert!(!is_pcap(b"not a pcap file at all, no"));
        assert!(!is_pcap(&MAGIC_MICROSECONDS.to_le_bytes()));
    }

    #[test]
    fn a_file_is_cut_at_the_last_whole_packet_under_the_limit() {
        let file = sample(10, 100);
        let cut = truncate(&file, 24 + 3 * 116 + 50);
        assert_eq!(cut.packet_count, 3);
        assert_eq!(cut.buffer.len(), 24 + 3 * 116);
        assert_eq!(inspect(&cut.buffer).whole_length, cut.buffer.len());

        let all = truncate(&file, usize::MAX);
        assert_eq!(all.packet_count, 10);
        assert_eq!(all.buffer, file);
    }

    #[test]
    fn a_half_written_last_record_is_dropped_even_under_the_limit() {
        let mut file = sample(2, 60);
        file.extend_from_slice(&sample(1, 60)[24..60]);
        let cut = truncate(&file, usize::MAX);
        assert_eq!(cut.packet_count, 2);
        assert_eq!(cut.buffer, sample(2, 60));
    }

    #[test]
    fn a_record_longer_than_any_packet_ends_the_file() {
        let mut file = sample(1, 60);
        file.extend_from_slice(&[0; 8]);
        file.extend_from_slice(&300_000u32.to_le_bytes());
        file.extend_from_slice(&300_000u32.to_le_bytes());
        file.extend(std::iter::repeat_n(0u8, 300_000));
        assert_eq!(inspect(&file).packet_count, 1);
        assert_eq!(truncate(&file, usize::MAX).packet_count, 1);
    }

    #[test]
    fn what_is_not_a_pcap_file_comes_back_empty() {
        assert_eq!(
            truncate(b"tcpdump: eth0: No such device exists", 1024),
            PcapTruncation {
                buffer: Vec::new(),
                packet_count: 0,
            }
        );
        assert_eq!(truncate(&sample(1, 60), 10).packet_count, 0);
        assert_eq!(truncate(&sample(1, 60), 10).buffer, Vec::<u8>::new());
    }
}
