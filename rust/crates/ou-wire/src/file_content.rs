//! Whether a file holds what its type says (`Types/File/FileContentCheck.ts`).
//!
//! A file's type is whatever its sender said it is, and a browser goes by the name's extension:
//! a web page renamed to `report.pdf` is sent as `application/pdf`. So the first bytes of a file
//! are read as well: every kind of file a form or a custom field takes begins with a signature of
//! its own, and a text file is text. Only the start of the file is read, in a single pass.

/// How much of a file is read to check it (`FILE_CONTENT_HEAD_LENGTH`).
pub const HEAD_LENGTH: usize = 8192;

/// The kinds of file a file custom field takes (`CUSTOM_FIELD_FILE_TYPES`), and so a form, and
/// what a workflow is handed of a record: documents, pictures, text and data, archives and packet
/// captures. Never an SVG, which can carry script.
pub const CUSTOM_FIELD_FILE_MIME_TYPES: &[&str] = &[
    "application/pdf",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.oasis.opendocument.text",
    "application/rtf",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.presentation",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
    "image/avif",
    "image/heic",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
    "application/zip",
    "application/vnd.tcpdump.pcap",
];

/// Readers find a PDF's header anywhere in its first kilobyte.
const PDF_HEADER_WINDOW: usize = 1024;

/// The byte order mark a UTF-8 text may begin with.
const UTF8_MARK: &[u8] = &[0xef, 0xbb, 0xbf];

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

const JPEG: &[u8] = &[0xff, 0xd8, 0xff];

/// An OLE compound file: Word, Excel and PowerPoint before 2007.
const OLE: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

/// A ZIP archive: a local file header, or the end of an empty archive. Every Office Open XML and
/// OpenDocument file is one.
const ZIP: &[&[u8]] = &[b"PK\x03\x04", b"PK\x05\x06"];

const TIFF: &[&[u8]] = &[b"II\x2a\x00", b"MM\x00\x2a"];

/// libpcap in both byte orders, with microseconds and with nanoseconds, and pcapng.
const PCAP: &[&[u8]] = &[
    &[0xa1, 0xb2, 0xc3, 0xd4],
    &[0xd4, 0xc3, 0xb2, 0xa1],
    &[0xa1, 0xb2, 0x3c, 0x4d],
    &[0x4d, 0x3c, 0xb2, 0xa1],
    &[0x0a, 0x0d, 0x0d, 0x0a],
];

/// The ISO base media brands of an AVIF image.
const AVIF_BRANDS: &[&[u8]] = &[b"avif", b"avis", b"mif1", b"msf1"];

/// Those of a HEIC or HEIF one.
const HEIC_BRANDS: &[&[u8]] = &[
    b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1",
];

/// Whether a file of `size` bytes holds what the type `file_type` says, judged by how it begins:
/// `head` is all of it, or at least its first [`HEAD_LENGTH`] bytes. An empty file holds nothing
/// of any type, and a type with no rule here is refused: nothing is taken on its name alone.
pub fn is_file_content_of_type(file_type: &str, head: &[u8], size: usize) -> bool {
    if head.is_empty() {
        return false;
    }
    let head = &head[..head.len().min(HEAD_LENGTH)];
    let is_whole_file = head.len() >= size;
    match file_type {
        "image/png" => head.starts_with(PNG),
        "image/jpeg" => head.starts_with(JPEG),
        "image/gif" => starts_with_any(head, &[b"GIF87a", b"GIF89a"]),
        "image/webp" => head.starts_with(b"RIFF") && holds_at(head, 8, b"WEBP"),
        "image/bmp" => head.starts_with(b"BM"),
        "image/tiff" => starts_with_any(head, TIFF),
        "image/avif" => is_heif(head, AVIF_BRANDS),
        "image/heic" => is_heif(head, HEIC_BRANDS),
        "application/pdf" => has_pdf_header(head),
        "application/rtf" => head.starts_with(b"{\\rtf"),
        "application/msword" | "application/vnd.ms-excel" | "application/vnd.ms-powerpoint" => {
            head.starts_with(OLE)
        }
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        | "application/vnd.oasis.opendocument.text"
        | "application/vnd.oasis.opendocument.spreadsheet"
        | "application/vnd.oasis.opendocument.presentation"
        | "application/zip" => starts_with_any(head, ZIP),
        "application/vnd.tcpdump.pcap" => starts_with_any(head, PCAP),
        "text/plain" | "text/markdown" | "text/csv" => {
            is_utf16_text(head) || is_utf8_text(head, is_whole_file)
        }
        "application/json" => is_json_text(head, is_whole_file),
        _ => false,
    }
}

fn starts_with_any(head: &[u8], signatures: &[&[u8]]) -> bool {
    signatures
        .iter()
        .any(|signature| head.starts_with(signature))
}

/// Whether `head` holds `wanted` from the byte `offset` on.
fn holds_at(head: &[u8], offset: usize, wanted: &[u8]) -> bool {
    head.get(offset..offset + wanted.len()) == Some(wanted)
}

/// A HEIF container: an `ftyp` box first, with one of these major brands.
fn is_heif(head: &[u8], brands: &[&[u8]]) -> bool {
    holds_at(head, 4, b"ftyp") && brands.iter().any(|brand| holds_at(head, 8, brand))
}

fn has_pdf_header(head: &[u8]) -> bool {
    head[..head.len().min(PDF_HEADER_WINDOW)]
        .windows(5)
        .any(|window| window == b"%PDF-")
}

/// Whether the bytes read are text: UTF-8 (ASCII included) with no control character but tab,
/// line breaks, form feed and escape. A character cut off by the end of what was read counts,
/// unless the file ends there.
fn is_utf8_text(head: &[u8], is_whole_file: bool) -> bool {
    let mut rest = head.strip_prefix(UTF8_MARK).unwrap_or(head);
    while let Some((&lead, after_lead)) = rest.split_first() {
        let continuation_bytes = match lead {
            b'\t' | b'\n' | 0x0c | b'\r' | 0x1b | 0x20..=0x7e => 0,
            0xc2..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            _ => return false,
        };
        if after_lead.len() < continuation_bytes {
            return !is_whole_file;
        }
        let (continuation, following) = after_lead.split_at(continuation_bytes);
        if !continuation.iter().all(|byte| (0x80..=0xbf).contains(byte)) {
            return false;
        }
        rest = following;
    }
    true
}

/// Text saved as UTF-16 with its byte order mark, how spreadsheet programs often save a CSV,
/// with no NUL character in it.
fn is_utf16_text(head: &[u8]) -> bool {
    (head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]))
        && head[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .all(|unit| *unit != [0, 0])
}

/// Text whose first character, past white space, opens an object or a list.
fn is_json_text(head: &[u8], is_whole_file: bool) -> bool {
    is_utf8_text(head, is_whole_file)
        && head
            .strip_prefix(UTF8_MARK)
            .unwrap_or(head)
            .iter()
            .find(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
            .is_some_and(|byte| matches!(byte, b'{' | b'['))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

    /// Whether the whole file `bytes` holds what `file_type` says.
    fn holds(file_type: &str, bytes: &[u8]) -> bool {
        is_file_content_of_type(file_type, bytes, bytes.len())
    }

    /// Each type with a file that is one, as `FileContentCheck.ts` reads it.
    fn files() -> Vec<(&'static str, Vec<u8>)> {
        let late_pdf = [vec![b'\n'; 1019], b"%PDF-1.7".to_vec()].concat();
        vec![
            ("image/png", PNG.to_vec()),
            ("image/jpeg", vec![0xff, 0xd8, 0xff, 0xe0, 0x00]),
            ("image/gif", b"GIF87a..".to_vec()),
            ("image/gif", b"GIF89a..".to_vec()),
            ("image/webp", b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec()),
            ("image/bmp", b"BM\x36\x00".to_vec()),
            ("image/tiff", b"II\x2a\x00\x08".to_vec()),
            ("image/tiff", b"MM\x00\x2a\x00".to_vec()),
            ("image/avif", b"\x00\x00\x00\x20ftypavif".to_vec()),
            ("image/heic", b"\x00\x00\x00\x20ftypheic".to_vec()),
            ("image/heic", b"\x00\x00\x00\x20ftypmif1".to_vec()),
            ("application/pdf", b"%PDF-1.7".to_vec()),
            ("application/pdf", late_pdf),
            ("application/rtf", b"{\\rtf1\\ansi".to_vec()),
            ("application/msword", OLE.to_vec()),
            ("application/vnd.ms-excel", OLE.to_vec()),
            ("application/vnd.ms-powerpoint", OLE.to_vec()),
            (DOCX, b"PK\x03\x04\x14\x00".to_vec()),
            ("application/zip", b"PK\x05\x06\x00\x00".to_vec()),
            (
                "application/vnd.tcpdump.pcap",
                vec![0xd4, 0xc3, 0xb2, 0xa1, 2],
            ),
            (
                "application/vnd.tcpdump.pcap",
                vec![0x0a, 0x0d, 0x0d, 0x0a, 0x1c],
            ),
            ("text/plain", "caf\u{e9} \u{1f600}\n\x1b[0m".into()),
            ("text/markdown", b"# Title\r\n\tcode\x0c".to_vec()),
            ("text/csv", b"\xff\xfea\x00,\x00b\x00".to_vec()),
            ("text/csv", b"\xfe\xff\x00a\x00,\x00b".to_vec()),
            ("application/json", b"\xef\xbb\xbf \r\n\t{\"a\":1}".to_vec()),
            ("application/json", b"[1]".to_vec()),
        ]
    }

    #[test]
    fn a_file_is_taken_for_what_it_holds() {
        for (file_type, bytes) in files() {
            assert!(holds(file_type, &bytes), "{file_type}: {bytes:?}");
        }
    }

    #[test]
    fn a_file_that_does_not_hold_what_its_type_says_is_refused() {
        let page = b"<!doctype html><script>alert(1)</script>".to_vec();
        for (file_type, _) in files() {
            assert!(!holds(file_type, b""), "{file_type}");
            if !file_type.starts_with("text/") {
                assert!(!holds(file_type, &page), "{file_type}");
            }
        }
        let refused: Vec<(&str, Vec<u8>)> = vec![
            // A header past the first kilobyte is not one.
            (
                "application/pdf",
                [vec![b'\n'; 1020], b"%PDF-1.7".to_vec()].concat(),
            ),
            ("image/webp", b"RIFF\x10\x00\x00\x00WAVEfmt ".to_vec()),
            ("image/avif", b"\x00\x00\x00\x20ftypheic".to_vec()),
            ("image/heic", b"\x00\x00\x00\x20ftypisom".to_vec()),
            ("image/heic", b"\x00\x00\x00\x20ftyp".to_vec()),
            // A program, and other bytes no text holds.
            ("text/plain", b"\x7fELF\x02\x01".to_vec()),
            ("text/plain", b"a\x00b".to_vec()),
            ("text/plain", b"a\x80b".to_vec()),
            ("text/plain", b"\xc3(".to_vec()),
            ("text/csv", b"\xff\xfea\x00\x00\x00".to_vec()),
            ("application/json", b"\"text\"".to_vec()),
            ("application/json", b" \n".to_vec()),
            // Types with no rule, whatever they hold.
            ("application/octet-stream", b"text".to_vec()),
            ("text/html", page),
            ("image/svg+xml", b"<svg/>".to_vec()),
            ("", b"text".to_vec()),
        ];
        for (file_type, bytes) in refused {
            assert!(!holds(file_type, &bytes), "{file_type}: {bytes:?}");
        }
    }

    #[test]
    fn a_character_cut_off_by_the_end_of_what_is_read_counts_only_there() {
        // Two bytes of the three of a euro sign end what is read of a longer file.
        let mut long = vec![b'a'; HEAD_LENGTH - 2];
        long.extend_from_slice("\u{20ac} and more".as_bytes());
        assert!(holds("text/plain", &long));
        // The same two bytes end this file.
        assert!(!holds("text/plain", b"a\xe2\x82"));
        // What comes after the part that is read is not looked at.
        let mut late = vec![b'a'; HEAD_LENGTH];
        late.push(0);
        assert!(holds("text/plain", &late));
        assert!(!holds("text/plain", &late[HEAD_LENGTH - 1..]));
    }
}
