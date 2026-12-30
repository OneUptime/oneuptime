//! What an SMS is written as on an SMPP session, as the Node release's `SmppEncoding` wrote it
//! (#15515): GSM 03.38 unpacked septets (`data_coding = 0x00`) when every character is in the
//! GSM-7 alphabet or its extension table, else UCS-2 (UTF-16BE, `data_coding = 0x08`); and a
//! message longer than one SMS cut into concatenated parts, each led by a User Data Header
//! (`05 00 03 <reference> <parts> <part>`, `esm_class = 0x40`).
//!
//! - GSM-7: up to 160 septets in one SMS, 153 a part; an extension character (`{`, `€`...) is
//!   two septets (`0x1B` and its code) and is never cut between two parts.
//! - UCS-2: up to 70 UTF-16 code units in one SMS, 67 a part; a surrogate pair is never cut
//!   between two parts.
//! - At most 255 parts: the rest of a longer text is not sent.

/// `data_coding` of GSM 03.38 (`SMPP_DATA_CODING_GSM7`).
pub const SMPP_DATA_CODING_GSM7: u8 = 0x00;
/// `data_coding` of UCS-2 (`SMPP_DATA_CODING_UCS2`).
pub const SMPP_DATA_CODING_UCS2: u8 = 0x08;
/// `esm_class` of a message with no header (`SMPP_ESM_CLASS_DEFAULT`).
pub const SMPP_ESM_CLASS_DEFAULT: u8 = 0x00;
/// `esm_class` of a part led by a User Data Header (`SMPP_ESM_CLASS_UDHI`).
pub const SMPP_ESM_CLASS_UDHI: u8 = 0x40;

const GSM7_SINGLE_LIMIT: usize = 160;
const GSM7_MULTIPART_LIMIT: usize = 153;
const UCS2_SINGLE_UNITS: usize = 70;
const UCS2_MULTIPART_UNITS: usize = 67;
const GSM7_ESCAPE_BYTE: u8 = 0x1b;
const MAX_PARTS: usize = 255;

/// The GSM 03.38 default alphabet, by its septet (`0x00..=0x7F`); `0x1B` is the escape.
const GSM7_BASIC_CHARS: [char; 128] = [
    '@', '£', '$', '¥', 'è', 'é', 'ù', 'ì', 'ò', 'Ç', '\n', 'Ø', 'ø', '\r', 'Å', 'å', //
    'Δ', '_', 'Φ', 'Γ', 'Λ', 'Ω', 'Π', 'Ψ', 'Σ', 'Θ', 'Ξ', '\u{1b}', 'Æ', 'æ', 'ß', 'É', //
    ' ', '!', '"', '#', '¤', '%', '&', '\'', '(', ')', '*', '+', ',', '-', '.', '/', //
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ':', ';', '<', '=', '>', '?', //
    '¡', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', //
    'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', 'Ä', 'Ö', 'Ñ', 'Ü', '§', //
    '¿', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', //
    'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'ä', 'ö', 'ñ', 'ü', 'à', //
];

/// The GSM 03.38 extension table, each written after `0x1B`.
const GSM7_EXTENSION: [(char, u8); 10] = [
    ('\u{c}', 0x0a),
    ('^', 0x14),
    ('{', 0x28),
    ('}', 0x29),
    ('\\', 0x2f),
    ('[', 0x3c),
    ('~', 0x3d),
    (']', 0x3e),
    ('|', 0x40),
    ('€', 0x65),
];

/// How a text goes out on an SMPP session (`SmppEncodedMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmppEncodedMessage {
    /// Whether it is written in GSM-7 (`false`: UCS-2).
    pub is_gsm7: bool,
    /// Its `data_coding`.
    pub data_coding: u8,
    /// Its `esm_class`: with a User Data Header when it goes in parts.
    pub esm_class: u8,
    /// The `short_message` of each `submit_sm`, in order.
    pub segments: Vec<Vec<u8>>,
}

/// The septets `ch` is written as in GSM-7, or `None` when it is not in the alphabet
/// (`encodeGsm7Char`).
pub fn encode_gsm7_char(ch: char) -> Option<Vec<u8>> {
    if ch != '\u{1b}' {
        if let Some(position) = GSM7_BASIC_CHARS.iter().position(|&basic| basic == ch) {
            return u8::try_from(position).ok().map(|septet| vec![septet]);
        }
    }
    GSM7_EXTENSION
        .iter()
        .find(|(extended, _)| *extended == ch)
        .map(|(_, code)| vec![GSM7_ESCAPE_BYTE, *code])
}

/// Whether every character of `text` is in GSM-7's alphabet or its extension table
/// (`canEncodeGsm7`).
pub fn can_encode_gsm7(text: &str) -> bool {
    text.chars().all(|ch| encode_gsm7_char(ch).is_some())
}

/// `text` in GSM-7 unpacked septets, the characters not in the alphabet left out
/// (`encodeGsm7`, which a caller reaches only for a text [`can_encode_gsm7`] took).
pub fn encode_gsm7(text: &str) -> Vec<u8> {
    text.chars()
        .filter_map(encode_gsm7_char)
        .flatten()
        .collect()
}

/// `text` in UCS-2: UTF-16BE, two bytes a code unit (`encodeUcs2`).
pub fn encode_ucs2(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// The User Data Header of part `part` of `parts` of message `reference` (`buildConcatUdh`).
fn concat_udh(reference: u8, parts: u8, part: u8) -> [u8; 6] {
    [0x05, 0x00, 0x03, reference, parts, part]
}

/// `text` in GSM-7 parts of 153 septets at most, an escape pair never cut (`splitGsm7IntoParts`).
fn split_gsm7(text: &str) -> Vec<Vec<u8>> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    for septets in text.chars().filter_map(encode_gsm7_char) {
        if current.len() + septets.len() > GSM7_MULTIPART_LIMIT && !current.is_empty() {
            parts.push(std::mem::take(&mut current));
        }
        current.extend(septets);
    }
    if !current.is_empty() || parts.is_empty() {
        parts.push(current);
    }
    parts
}

/// `text` in UCS-2 parts of 67 code units at most, a surrogate pair never cut
/// (`splitUcs2IntoParts`).
fn split_ucs2(text: &str) -> Vec<Vec<u8>> {
    let mut parts: Vec<Vec<u16>> = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for ch in text.chars() {
        let mut units = [0u16; 2];
        let units = ch.encode_utf16(&mut units);
        if current.len() + units.len() > UCS2_MULTIPART_UNITS && !current.is_empty() {
            parts.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(units);
    }
    if !current.is_empty() || parts.is_empty() {
        parts.push(current);
    }
    parts
        .into_iter()
        .map(|units| units.into_iter().flat_map(u16::to_be_bytes).collect())
        .collect()
}

/// The parts `segments` go out as, each led by its User Data Header: 255 at most.
fn with_headers(segments: Vec<Vec<u8>>, reference: u8) -> Vec<Vec<u8>> {
    let kept: Vec<Vec<u8>> = segments.into_iter().take(MAX_PARTS).collect();
    let total = u8::try_from(kept.len()).unwrap_or(u8::MAX);
    kept.into_iter()
        .enumerate()
        .map(|(index, part)| {
            let number = u8::try_from(index + 1).unwrap_or(u8::MAX);
            let mut segment = concat_udh(reference, total, number).to_vec();
            segment.extend(part);
            segment
        })
        .collect()
}

/// How `text` goes out on an SMPP session (`segmentSmsMessage`): in one `submit_sm` when it
/// fits one SMS, else in parts that share `reference`, each led by its User Data Header.
pub fn segment_sms_message(text: &str, reference: u8) -> SmppEncodedMessage {
    if can_encode_gsm7(text) {
        let whole = encode_gsm7(text);
        if whole.len() <= GSM7_SINGLE_LIMIT {
            return SmppEncodedMessage {
                is_gsm7: true,
                data_coding: SMPP_DATA_CODING_GSM7,
                esm_class: SMPP_ESM_CLASS_DEFAULT,
                segments: vec![whole],
            };
        }
        return SmppEncodedMessage {
            is_gsm7: true,
            data_coding: SMPP_DATA_CODING_GSM7,
            esm_class: SMPP_ESM_CLASS_UDHI,
            segments: with_headers(split_gsm7(text), reference),
        };
    }
    if text.encode_utf16().count() <= UCS2_SINGLE_UNITS {
        return SmppEncodedMessage {
            is_gsm7: false,
            data_coding: SMPP_DATA_CODING_UCS2,
            esm_class: SMPP_ESM_CLASS_DEFAULT,
            segments: vec![encode_ucs2(text)],
        };
    }
    SmppEncodedMessage {
        is_gsm7: false,
        data_coding: SMPP_DATA_CODING_UCS2,
        esm_class: SMPP_ESM_CLASS_UDHI,
        segments: with_headers(split_ucs2(text), reference),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl SmppEncodedMessage {
        /// Its encoding as the SMS log names it (`GSM7`, `UCS2`).
        fn encoding_name(&self) -> &'static str {
            if self.is_gsm7 {
                "GSM7"
            } else {
                "UCS2"
            }
        }
    }

    #[test]
    fn a_short_text_is_one_gsm7_message_in_its_own_septets() {
        let one = segment_sms_message("Incident #12 declared", 7);
        assert_eq!(
            (one.is_gsm7, one.data_coding, one.esm_class),
            (true, SMPP_DATA_CODING_GSM7, SMPP_ESM_CLASS_DEFAULT)
        );
        assert_eq!(one.segments, vec![b"Incident #12 declared".to_vec()]);
        // GSM 03.38's own codes, not ASCII: `@` is 0x00, `$` 0x02, `_` 0x11, and an extension
        // character is the escape and its code.
        assert_eq!(encode_gsm7("@$_"), vec![0x00, 0x02, 0x11]);
        assert_eq!(encode_gsm7("{€}"), vec![0x1b, 0x28, 0x1b, 0x65, 0x1b, 0x29]);
        assert_eq!(encode_gsm7("Ü\nä"), vec![0x5e, 0x0a, 0x7b]);
        assert!(can_encode_gsm7("Prix: 5 € [ok]"));
        assert!(!can_encode_gsm7("Сервер"));
        assert!(!can_encode_gsm7("\u{1b}"), "the escape is no character");
        // 160 septets fit one SMS.
        assert_eq!(segment_sms_message(&"a".repeat(160), 7).segments.len(), 1);
        assert_eq!(segment_sms_message(&"€".repeat(80), 7).segments.len(), 1);
    }

    #[test]
    fn a_long_gsm7_text_goes_in_parts_of_153_septets_each_led_by_its_header() {
        let long = segment_sms_message(&"a".repeat(161), 0x2a);
        assert_eq!(
            (long.data_coding, long.esm_class),
            (SMPP_DATA_CODING_GSM7, SMPP_ESM_CLASS_UDHI)
        );
        assert_eq!(long.segments.len(), 2);
        assert_eq!(long.segments[0][..6], [0x05, 0x00, 0x03, 0x2a, 2, 1]);
        assert_eq!(long.segments[0].len(), 6 + 153);
        assert_eq!(long.segments[1][..6], [0x05, 0x00, 0x03, 0x2a, 2, 2]);
        assert_eq!(long.segments[1][6..], vec![b'a'; 8][..]);
        // An extension character is never cut between two parts: 152 septets and its two
        // would make 154, so it opens the second part.
        let edge = segment_sms_message(&format!("{}€{}", "a".repeat(152), "b".repeat(7)), 1);
        assert_eq!(edge.segments.len(), 2);
        assert_eq!(edge.segments[0].len(), 6 + 152);
        assert_eq!(edge.segments[1][6..8], [0x1b, 0x65]);
        assert_eq!(edge.segments[1][8..], vec![b'b'; 7][..]);
    }

    #[test]
    fn a_text_in_another_script_goes_in_ucs2_and_its_surrogate_pairs_stay_whole() {
        let short = segment_sms_message("Сервер недоступен", 3);
        assert_eq!(
            (short.is_gsm7, short.data_coding, short.esm_class),
            (false, SMPP_DATA_CODING_UCS2, SMPP_ESM_CLASS_DEFAULT)
        );
        assert_eq!(short.segments, vec![encode_ucs2("Сервер недоступен")]);
        assert_eq!(
            &encode_ucs2("Я🚨")[..],
            &[0x04, 0x2f, 0xd8, 0x3d, 0xde, 0xa8]
        );
        // 70 code units fit one SMS, 71 go in parts of 67.
        assert_eq!(segment_sms_message(&"Я".repeat(70), 3).segments.len(), 1);
        let long = segment_sms_message(&"Я".repeat(71), 3);
        assert_eq!(long.esm_class, SMPP_ESM_CLASS_UDHI);
        assert_eq!(long.segments.len(), 2);
        assert_eq!(long.segments[0].len(), 6 + 67 * 2);
        assert_eq!(long.segments[1].len(), 6 + 4 * 2);
        // 66 units and a pair would make 68: the pair opens the next part.
        let pair = segment_sms_message(&format!("{}🚨{}", "Я".repeat(66), "x".repeat(4)), 3);
        assert_eq!(pair.segments.len(), 2);
        assert_eq!(pair.segments[0].len(), 6 + 66 * 2);
        assert_eq!(
            pair.segments[1][6..],
            [0xd8, 0x3d, 0xde, 0xa8, 0x00, b'x', 0x00, b'x', 0x00, b'x', 0x00, b'x']
        );
    }

    #[test]
    fn a_text_of_more_than_255_parts_is_cut_at_255() {
        let huge = segment_sms_message(&"a".repeat(153 * 300), 9);
        assert_eq!(huge.segments.len(), 255);
        assert_eq!(huge.segments[254][..6], [0x05, 0x00, 0x03, 9, 255, 255]);
        assert_eq!(huge.encoding_name(), "GSM7");
        assert_eq!(segment_sms_message("", 0).segments, vec![Vec::<u8>::new()]);
    }
}
