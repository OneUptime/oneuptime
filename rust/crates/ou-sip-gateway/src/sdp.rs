//! RFC 4566 SDP offers and answers with RFC 4568 SDES-SRTP keys (`SdpParser.ts`):
//! G.711 PCMU (payload type 0) and PCMA (8), RFC 4733 telephone-events, and
//! RTP/SAVP with `a=crypto` lines when SRTP is on.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use rand::RngCore;

use ou_config::js::is_whitespace;

use crate::js;
use crate::srtp::{SipSrtpMode, SrtpCryptoSuite, SRTP_KEY_MATERIAL_LENGTH, SRTP_MASTER_KEY_LENGTH};
use crate::GatewayError;

/// The G.711 codec a call carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NegotiatedCodec {
    #[default]
    Pcmu,
    Pcma,
}

impl NegotiatedCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pcmu => "PCMU",
            Self::Pcma => "PCMA",
        }
    }
}

/// One `a=crypto` line: its tag, suite and inline master key and salt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpCryptoAttribute {
    pub tag: u64,
    pub suite: SrtpCryptoSuite,
    pub master_key: [u8; 16],
    pub master_salt: [u8; 14],
    pub inline_key_material: String,
}

/// What the gateway reads of an SDP offer or answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSdpAnswer {
    pub remote_ip: String,
    pub remote_rtp_port: u64,
    pub codec: NegotiatedCodec,
    pub codec_payload_type: u8,
    pub telephone_event_payload_type: Option<u64>,
    pub media_protocol: String,
    pub is_srtp: bool,
    pub crypto_attributes: Vec<SdpCryptoAttribute>,
    pub direction: SdpDirection,
    /// The names of the sound formats it lists, when G.711 is not among them.
    pub without_g711: Option<String>,
}

impl ParsedSdpAnswer {
    /// Whether it wants its sound encrypted, and none that is not.
    pub(crate) fn takes_srtp_alone(&self) -> bool {
        matches!(self.media_protocol.as_str(), "RTP/SAVP" | "RTP/SAVPF")
    }
}

/// Which way the sound goes, as the one who describes it wants it (RFC 3264, 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SdpDirection {
    #[default]
    SendRecv,
    SendOnly,
    RecvOnly,
    Inactive,
}

impl SdpDirection {
    /// The one an attribute line names.
    fn of(line: &str) -> Option<Self> {
        [
            Self::SendRecv,
            Self::SendOnly,
            Self::RecvOnly,
            Self::Inactive,
        ]
        .into_iter()
        .find(|direction| line.eq_ignore_ascii_case(direction.line()))
    }

    fn line(self) -> &'static str {
        match self {
            Self::SendRecv => "a=sendrecv",
            Self::SendOnly => "a=sendonly",
            Self::RecvOnly => "a=recvonly",
            Self::Inactive => "a=inactive",
        }
    }

    /// The same as the other end has it.
    fn mirrored(self) -> Self {
        match self {
            Self::SendOnly => Self::RecvOnly,
            Self::RecvOnly => Self::SendOnly,
            both => both,
        }
    }

    /// Whether whoever says so takes sound. When not, the call is on hold.
    pub fn takes_sound(self) -> bool {
        matches!(self, Self::SendRecv | Self::RecvOnly)
    }
}

/// The address of one who takes no sound (RFC 3264, 8.4).
pub(crate) const NOWHERE: &str = "0.0.0.0";

fn crypto_attribute_of(
    tag: u64,
    suite: SrtpCryptoSuite,
    material: &[u8],
) -> Option<SdpCryptoAttribute> {
    let key = material.get(..SRTP_MASTER_KEY_LENGTH)?;
    let salt = material.get(SRTP_MASTER_KEY_LENGTH..SRTP_KEY_MATERIAL_LENGTH)?;
    Some(SdpCryptoAttribute {
        tag,
        suite,
        master_key: key.try_into().ok()?,
        master_salt: salt.try_into().ok()?,
        inline_key_material: STANDARD.encode(material.get(..SRTP_KEY_MATERIAL_LENGTH)?),
    })
}

/// A fresh master key and salt for `suite` (`generateSdpCryptoAttribute`).
pub fn generate_sdp_crypto_attribute(tag: u64, suite: SrtpCryptoSuite) -> SdpCryptoAttribute {
    let mut material = [0_u8; SRTP_KEY_MATERIAL_LENGTH];
    rand::thread_rng().fill_bytes(&mut material);
    let mut key = [0_u8; 16];
    let mut salt = [0_u8; 14];
    key.copy_from_slice(&material[..SRTP_MASTER_KEY_LENGTH]);
    salt.copy_from_slice(&material[SRTP_MASTER_KEY_LENGTH..]);
    SdpCryptoAttribute {
        tag,
        suite,
        master_key: key,
        master_salt: salt,
        inline_key_material: STANDARD.encode(material),
    }
}

/// The offer's two keys: tag 1 with 80-bit tags, tag 2 with 32-bit tags
/// (`generateDefaultSdesOffers`).
pub fn generate_default_sdes_offers() -> Vec<SdpCryptoAttribute> {
    vec![
        generate_sdp_crypto_attribute(1, SrtpCryptoSuite::AesCm128HmacSha1_80),
        generate_sdp_crypto_attribute(2, SrtpCryptoSuite::AesCm128HmacSha1_32),
    ]
}

/// `a=crypto:<tag> <suite> inline:<key>` (`formatSdpCryptoLine`).
pub fn format_sdp_crypto_line(attr: &SdpCryptoAttribute) -> String {
    format!(
        "a=crypto:{} {} inline:{}",
        attr.tag,
        attr.suite.as_str(),
        attr.inline_key_material
    )
}

/// Base64 as Node's `Buffer.from(text, "base64")` reads the characters an
/// `a=crypto` key may hold: up to the first `=`, a trailing partial byte dropped.
fn decode_base64_loosely(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut bits: u32 = 0;
    let mut count = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push(u8::try_from((bits >> count) & 0xff).unwrap_or_default());
        }
    }
    out
}

/// `/^a=crypto:(\d+)\s+(\S+)\s+inline:([A-Za-z0-9+/=]+)(?:[|\s;].*)?$/i`
/// on a trimmed line: the tag's digits, the suite and the key's characters.
fn match_crypto_line(line: &str) -> Option<(&str, &str, &str)> {
    let prefix = line.get(..9)?;
    if !prefix.eq_ignore_ascii_case("a=crypto:") {
        return None;
    }
    let rest = &line[9..];
    let digits_end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let tag = &rest[..digits_end];
    let after_tag = &rest[digits_end..];
    let suite_text = after_tag.trim_start_matches(is_whitespace);
    if suite_text.len() == after_tag.len() {
        return None;
    }
    let suite_end = suite_text.find(is_whitespace)?;
    let suite = &suite_text[..suite_end];
    let key_text = suite_text[suite_end..].trim_start_matches(is_whitespace);
    let inline = key_text.get(..7)?;
    if !inline.eq_ignore_ascii_case("inline:") {
        return None;
    }
    let key_text = &key_text[7..];
    let key_end = key_text
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'='))
        .unwrap_or(key_text.len());
    if key_end == 0 {
        return None;
    }
    let after_key = &key_text[key_end..];
    let tail_ok = match after_key.chars().next() {
        None => true,
        Some(first) if first == '|' || first == ';' || is_whitespace(first) => {
            // `.*$`: nothing after may end a line.
            !after_key[first.len_utf8()..]
                .chars()
                .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
        }
        Some(_) => false,
    };
    if !tail_ok {
        return None;
    }
    Some((tag, suite, &key_text[..key_end]))
}

/// Reads one `a=crypto` line (`parseSdpCryptoLine`): a tag from 1, a
/// supported suite, and at least 30 bytes of key and salt.
pub fn parse_sdp_crypto_line(line: &str) -> Option<SdpCryptoAttribute> {
    let (tag, suite, key) = match_crypto_line(ou_config::js::trim(line))?;
    let tag = tag.parse::<u64>().unwrap_or(u64::MAX);
    if tag < 1 {
        return None;
    }
    let suite = SrtpCryptoSuite::parse(ou_config::js::trim(suite))?;
    let raw = decode_base64_loosely(ou_config::js::trim(key));
    if raw.len() < SRTP_KEY_MATERIAL_LENGTH {
        return None;
    }
    crypto_attribute_of(tag, suite, &raw)
}

/// What an offer is built from.
#[derive(Debug, Clone, Default)]
pub struct SdpOfferInput {
    pub local_ip: String,
    pub local_rtp_port: u16,
    /// `o=` session id; the current Unix time when unset.
    pub session_id: Option<String>,
    /// `o=` session version; the same as the id when unset.
    pub session_version: Option<u64>,
    /// The telephone-event payload type; 101 when unset.
    pub dtmf_payload_type: Option<u32>,
    pub srtp_mode: SipSrtpMode,
    pub crypto_attributes: Vec<SdpCryptoAttribute>,
}

/// The seconds since 1970, as `String(Math.floor(Date.now() / 1000))` writes them.
pub(crate) fn unix_seconds() -> String {
    chrono::Utc::now().timestamp().to_string()
}

/// The gateway's SDP offer (`buildSdpOffer`): PCMU, PCMA and
/// telephone-event, RTP/SAVP when SRTP is required, the keys when it is on.
pub fn build_sdp_offer(input: &SdpOfferInput) -> String {
    let sid = input
        .session_id
        .clone()
        .filter(|sid| !sid.is_empty())
        .unwrap_or_else(unix_seconds);
    let version = match input.session_version {
        Some(version) => version.to_string(),
        None => sid.clone(),
    };
    let dtmf_pt = input.dtmf_payload_type.unwrap_or(101);
    let media_profile = if input.srtp_mode == SipSrtpMode::Required {
        "RTP/SAVP"
    } else {
        "RTP/AVP"
    };

    let mut lines = vec![
        "v=0".to_string(),
        format!("o=oneuptime {sid} {version} IN IP4 {}", input.local_ip),
        "s=OneUptime Alert Call".to_string(),
        format!("c=IN IP4 {}", input.local_ip),
        "t=0 0".to_string(),
        format!(
            "m=audio {} {media_profile} 0 8 {dtmf_pt}",
            input.local_rtp_port
        ),
        "a=rtpmap:0 PCMU/8000".to_string(),
        "a=rtpmap:8 PCMA/8000".to_string(),
        format!("a=rtpmap:{dtmf_pt} telephone-event/8000"),
        format!("a=fmtp:{dtmf_pt} 0-15"),
    ];
    if input.srtp_mode != SipSrtpMode::Off {
        lines.extend(input.crypto_attributes.iter().map(format_sdp_crypto_line));
    }
    lines.push("a=ptime:20".to_string());
    lines.push("a=sendrecv".to_string());
    lines.push(String::new());
    lines.join("\r\n")
}

/// What the answer to a description is built from.
pub(crate) struct SdpAnswerInput<'a> {
    pub(crate) local_ip: &'a str,
    pub(crate) local_rtp_port: u16,
    pub(crate) session_id: &'a str,
    pub(crate) session_version: u64,
    pub(crate) offer: &'a ParsedSdpAnswer,
    /// Our key, when SRTP was agreed.
    pub(crate) key: Option<&'a SdpCryptoAttribute>,
}

/// The SDP answer to the other end's offer (`buildNegotiatedSdpAnswer`): the
/// codec the offer chose, its telephone-event, and our key.
pub(crate) fn build_sdp_answer(input: &SdpAnswerInput<'_>) -> String {
    let SdpAnswerInput {
        local_ip,
        local_rtp_port,
        session_id,
        session_version,
        offer,
        key,
    } = input;
    let mut payload_types = vec![offer.codec_payload_type.to_string()];
    if let Some(te) = offer.telephone_event_payload_type {
        payload_types.push(te.to_string());
    }
    let media_profile = match key {
        Some(_) if offer.takes_srtp_alone() => offer.media_protocol.as_str(),
        _ => "RTP/AVP",
    };
    let mut lines = vec![
        "v=0".to_string(),
        format!("o=oneuptime {session_id} {session_version} IN IP4 {local_ip}"),
        "s=OneUptime Inbound SIP Gateway".to_string(),
        format!("c=IN IP4 {local_ip}"),
        "t=0 0".to_string(),
        format!(
            "m=audio {local_rtp_port} {media_profile} {}",
            payload_types.join(" ")
        ),
        if offer.codec == NegotiatedCodec::Pcma {
            "a=rtpmap:8 PCMA/8000".to_string()
        } else {
            "a=rtpmap:0 PCMU/8000".to_string()
        },
    ];
    if let Some(te) = offer.telephone_event_payload_type {
        lines.push(format!("a=rtpmap:{te} telephone-event/8000"));
        lines.push(format!("a=fmtp:{te} 0-15"));
    }
    if let Some(key) = key {
        lines.push(format_sdp_crypto_line(key));
    }
    lines.push("a=ptime:20".to_string());
    lines.push(offer.direction.mirrored().line().to_string());
    lines.push(String::new());
    lines.join("\r\n")
}

/// `m=audio <port> <proto> <formats>`, as
/// `/^m=audio\s+(\d+)\s+(\S+)\s+(.+)$/i` reads it.
fn match_audio_media(line: &str) -> Option<(&str, &str, &str)> {
    let prefix = line.get(..7)?;
    if !prefix.eq_ignore_ascii_case("m=audio") {
        return None;
    }
    let rest = &line[7..];
    let after = rest.trim_start_matches(is_whitespace);
    if after.len() == rest.len() {
        return None;
    }
    let digits_end = after
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(after.len());
    if digits_end == 0 {
        return None;
    }
    let port = &after[..digits_end];
    let rest = &after[digits_end..];
    let proto_text = rest.trim_start_matches(is_whitespace);
    if proto_text.len() == rest.len() {
        return None;
    }
    let proto_end = proto_text.find(is_whitespace)?;
    let proto = &proto_text[..proto_end];
    // `\s+(.+)$` on a trimmed line: the formats follow the white space, and
    // none of their characters may end a line.
    let formats = proto_text[proto_end..].trim_start_matches(is_whitespace);
    if formats.is_empty()
        || formats
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    {
        return None;
    }
    Some((port, proto, formats))
}

/// `/^c=IN\s+IP4\s+([^\s/]+)/i`: the address of a connection line.
fn match_connection_ip4(line: &str) -> Option<&str> {
    let prefix = line.get(..4)?;
    if !prefix.eq_ignore_ascii_case("c=IN") {
        return None;
    }
    let rest = &line[4..];
    let after = rest.trim_start_matches(is_whitespace);
    if after.len() == rest.len() {
        return None;
    }
    let ip4 = after.get(..3)?;
    if !ip4.eq_ignore_ascii_case("IP4") {
        return None;
    }
    let rest = &after[3..];
    let address = rest.trim_start_matches(is_whitespace);
    if address.len() == rest.len() {
        return None;
    }
    let end = address
        .find(|ch: char| ch == '/' || is_whitespace(ch))
        .unwrap_or(address.len());
    if end == 0 {
        return None;
    }
    Some(&address[..end])
}

/// `/^a=rtpmap:(\d+)\s+([^/\s]+)(?:\/(\d+))?/i`: a payload type and its encoding's name.
fn match_rtpmap(line: &str) -> Option<(&str, &str)> {
    let prefix = line.get(..9)?;
    if !prefix.eq_ignore_ascii_case("a=rtpmap:") {
        return None;
    }
    let rest = &line[9..];
    let digits_end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let after = &rest[digits_end..];
    let name_text = after.trim_start_matches(is_whitespace);
    if name_text.len() == after.len() {
        return None;
    }
    let end = name_text
        .find(|ch: char| ch == '/' || is_whitespace(ch))
        .unwrap_or(name_text.len());
    if end == 0 {
        return None;
    }
    Some((&rest[..digits_end], &name_text[..end]))
}

/// The sound formats a description may list by their number alone (RFC 3551, 6).
const FORMATS: [(f64, &str); 8] = [
    (0.0, "PCMU"),
    (3.0, "GSM"),
    (4.0, "G723"),
    (8.0, "PCMA"),
    (9.0, "G722"),
    (13.0, "CN"),
    (15.0, "G728"),
    (18.0, "G729"),
];

/// How many formats are told of: no packet of sound can name more.
const MOST_FORMATS: usize = 128;
/// How much is told of the name of one, which is no longer (RFC 6838, 4.2).
const LONGEST_NAME: usize = 127;

/// The names of the formats `payload_types`, of which `named` have one in the description. Those
/// for keys and for the noise between words are none.
fn names_of(payload_types: &[f64], named: &[(f64, String)]) -> String {
    let mut formats: Vec<f64> = Vec::new();
    for format in payload_types {
        if formats.len() == MOST_FORMATS {
            break;
        }
        if !formats.contains(format) {
            formats.push(*format);
        }
    }
    let names: Vec<String> = formats
        .iter()
        .map(|format| {
            let own = named.iter().find(|(number, _)| number == format);
            let known = || FORMATS.iter().find(|(number, _)| number == format);
            match (own, known()) {
                (Some((_, name)), _) => ou_config::js::substring(name, LONGEST_NAME),
                (None, Some((_, name))) => (*name).to_string(),
                (None, None) => format!("number {format}"),
            }
        })
        .filter(|name| !name.eq_ignore_ascii_case("telephone-event") && name != "CN")
        .collect();
    if names.is_empty() {
        return "none".to_string();
    }
    names.join(", ")
}

/// Reads an SDP answer, or the offer of an inbound call (`parseSdpAnswer`):
/// the audio's address and port, the first G.711 codec it lists (PCMU when
/// it lists neither), its telephone-event payload type, its SDES keys, and
/// which way the sound goes.
pub fn parse_sdp_answer(sdp: &str) -> Result<ParsedSdpAnswer, GatewayError> {
    let mut remote_ip = String::new();
    let mut remote_rtp_port: u64 = 0;
    let mut media_protocol = "RTP/AVP".to_string();
    let mut media_payload_types: Vec<f64> = Vec::new();
    let mut in_audio_section = false;
    let mut telephone_event_pt: Option<u64> = None;
    let mut named_formats: Vec<(f64, String)> = Vec::new();
    let mut crypto_attributes = Vec::new();
    let mut direction = SdpDirection::default();
    let mut is_before_the_media = true;

    for raw_line in sdp.split('\n') {
        let line = ou_config::js::trim(raw_line.strip_suffix('\r').unwrap_or(raw_line));

        if line.starts_with("m=") {
            is_before_the_media = false;
            match match_audio_media(line) {
                Some((port, proto, formats)) => {
                    in_audio_section = true;
                    remote_rtp_port = port.parse::<u64>().unwrap_or(u64::MAX);
                    media_protocol = ou_config::js::trim(proto).to_uppercase();
                    media_payload_types = ou_config::js::trim(formats)
                        .split(is_whitespace)
                        .filter(|token| !token.is_empty())
                        .map(js::number_from_str)
                        .filter(|pt| js::is_integer(*pt))
                        .collect();
                }
                None => in_audio_section = false,
            }
            continue;
        }

        if let Some(ip) = match_connection_ip4(line) {
            if remote_ip.is_empty() || in_audio_section {
                remote_ip = js::trim_string(ip);
                continue;
            }
        }

        // What the audio's own lines say comes after what is said for the whole.
        if in_audio_section || is_before_the_media {
            direction = SdpDirection::of(line).unwrap_or(direction);
        }

        if in_audio_section {
            if let Some((pt, name)) = match_rtpmap(line) {
                named_formats.push((js::number_from_str(pt), name.to_string()));
                if name.to_lowercase() == "telephone-event" {
                    telephone_event_pt = Some(pt.parse::<u64>().unwrap_or(u64::MAX));
                    continue;
                }
            }
            if line.to_lowercase().starts_with("a=crypto:") {
                if let Some(attr) = parse_sdp_crypto_line(line) {
                    crypto_attributes.push(attr);
                }
            }
        }
    }

    if remote_ip.is_empty() || remote_rtp_port == 0 {
        return Err(GatewayError::Message(
            "SDP answer is missing remote audio IP or RTP port.".to_string(),
        ));
    }

    // The G.711 codec the peer listed first (PCMU = 0, PCMA = 8).
    let g711 = media_payload_types.iter().find_map(|pt| {
        if *pt == 0.0 {
            Some((NegotiatedCodec::Pcmu, 0))
        } else if *pt == 8.0 {
            Some((NegotiatedCodec::Pcma, 8))
        } else {
            None
        }
    });
    let without_g711 = match g711 {
        Some(_) => None,
        None => Some(names_of(&media_payload_types, &named_formats)),
    };
    let (codec, codec_payload_type) = g711.unwrap_or((NegotiatedCodec::Pcmu, 0));

    if remote_ip == NOWHERE {
        direction = match direction {
            SdpDirection::SendRecv | SdpDirection::SendOnly => SdpDirection::SendOnly,
            SdpDirection::RecvOnly | SdpDirection::Inactive => SdpDirection::Inactive,
        };
    }

    let is_srtp = media_protocol == "RTP/SAVP"
        || media_protocol == "RTP/SAVPF"
        || !crypto_attributes.is_empty();

    Ok(ParsedSdpAnswer {
        remote_ip,
        remote_rtp_port,
        codec,
        codec_payload_type,
        telephone_event_payload_type: telephone_event_pt,
        media_protocol,
        is_srtp,
        crypto_attributes,
        direction,
        without_g711,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_read_as_the_regular_expressions_read_them() {
        assert_eq!(
            match_audio_media("m=audio 5004 RTP/AVP 0 8 101"),
            Some(("5004", "RTP/AVP", "0 8 101"))
        );
        assert_eq!(match_audio_media("m=audio 5004 RTP/AVP"), None);
        assert_eq!(match_audio_media("m=audio 5004/2 RTP/AVP 0"), None);
        assert_eq!(
            match_connection_ip4("c=IN IP4 10.0.0.1/127"),
            Some("10.0.0.1")
        );
        assert_eq!(
            match_connection_ip4("c=in ip4 pbx.local"),
            Some("pbx.local")
        );
        assert_eq!(match_connection_ip4("c=IN IP6 ::1"), None);
        assert_eq!(
            match_rtpmap("a=rtpmap:96 telephone-event/8000"),
            Some(("96", "telephone-event"))
        );
        assert_eq!(
            match_crypto_line("a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:abc=|2^20|1:32"),
            Some(("1", "AES_CM_128_HMAC_SHA1_80", "abc="))
        );
        assert_eq!(
            match_crypto_line("a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:abc!"),
            None
        );
    }

    #[test]
    fn a_description_without_g711_says_what_it_has() -> Result<(), GatewayError> {
        for (formats, others) in [
            ("9 0 101", None),
            ("8", None),
            ("9 18 96 13 101", Some("G722, G729, opus")),
            ("97", Some("number 97")),
            ("101", Some("none")),
        ] {
            let read = parse_sdp_answer(&format!(
                "v=0\r\nc=IN IP4 192.0.2.1\r\nm=audio 4000 RTP/AVP {formats}\r\na=rtpmap:96 opus/48000/2\r\na=rtpmap:101 telephone-event/8000\r\n"
            ))?;
            assert_eq!(read.without_g711.as_deref(), others, "{formats}");
        }
        Ok(())
    }

    /// The log and the answer name them, and a caller outside may have written the description.
    #[test]
    fn many_formats_with_long_names_are_told_of_in_few_words() -> Result<(), GatewayError> {
        let name = "x".repeat(10_000);
        let same = "96 ".repeat(1_000);
        let others: Vec<String> = (1_000..3_000).map(|format| format.to_string()).collect();
        let read = parse_sdp_answer(&format!(
            "v=0\r\nc=IN IP4 192.0.2.1\r\nm=audio 4000 RTP/AVP 9 {same} 18 {}\r\na=rtpmap:96 {name}/8000\r\n",
            others.join(" ")
        ))?;
        let told = read.without_g711.unwrap_or_default();
        assert!(told.starts_with("G722, xxxx"), "{told}");
        assert!(told.contains("x, G729, number 1000, "), "{told}");
        assert!(told.len() < 3_000, "{}", told.len());
        Ok(())
    }

    #[test]
    fn a_description_says_which_way_the_sound_goes() -> Result<(), GatewayError> {
        let says = |whole: &str, address: &str, audio: &str| {
            parse_sdp_answer(&format!(
                "v=0\r\nc=IN IP4 {address}\r\n{whole}\r\nm=audio 4000 RTP/AVP 0\r\n{audio}\r\nm=video 0 RTP/AVP 31\r\na=recvonly\r\n"
            ))
            .map(|read| read.direction)
        };
        assert_eq!(says("", "192.0.2.1", "")?, SdpDirection::SendRecv);
        assert_eq!(says("a=sendonly", "192.0.2.1", "")?, SdpDirection::SendOnly);
        assert_eq!(
            says("a=sendonly", "192.0.2.1", "a=SendRecv")?,
            SdpDirection::SendRecv
        );
        assert_eq!(says("", "192.0.2.1", "a=recvonly")?, SdpDirection::RecvOnly);
        // How telephones put a call on hold before there were directions.
        assert_eq!(says("", "0.0.0.0", "a=sendrecv")?, SdpDirection::SendOnly);
        assert_eq!(says("", "0.0.0.0", "a=inactive")?, SdpDirection::Inactive);

        assert_eq!(SdpDirection::SendOnly.mirrored(), SdpDirection::RecvOnly);
        assert_eq!(SdpDirection::Inactive.mirrored(), SdpDirection::Inactive);
        assert!(!SdpDirection::SendOnly.takes_sound() && SdpDirection::RecvOnly.takes_sound());
        Ok(())
    }

    #[test]
    fn keys_decode_up_to_the_padding() {
        assert_eq!(decode_base64_loosely("AAAA=BBBB"), vec![0, 0, 0]);
        assert_eq!(decode_base64_loosely("TWE"), b"Ma".to_vec());
    }
}
