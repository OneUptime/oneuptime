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
}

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
    /// `o=` session id and version; the current Unix time when unset.
    pub session_id: Option<String>,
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
    let dtmf_pt = input.dtmf_payload_type.unwrap_or(101);
    let media_profile = if input.srtp_mode == SipSrtpMode::Required {
        "RTP/SAVP"
    } else {
        "RTP/AVP"
    };

    let mut lines = vec![
        "v=0".to_string(),
        format!("o=oneuptime {sid} {sid} IN IP4 {}", input.local_ip),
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

/// Reads an SDP answer, or the offer of an inbound call (`parseSdpAnswer`):
/// the audio's address and port, the first G.711 codec it lists (PCMU when
/// it lists neither), its telephone-event payload type, and its SDES keys.
pub fn parse_sdp_answer(sdp: &str) -> Result<ParsedSdpAnswer, GatewayError> {
    let mut remote_ip = String::new();
    let mut remote_rtp_port: u64 = 0;
    let mut media_protocol = "RTP/AVP".to_string();
    let mut media_payload_types: Vec<f64> = Vec::new();
    let mut in_audio_section = false;
    let mut telephone_event_pt: Option<u64> = None;
    let mut crypto_attributes = Vec::new();

    for raw_line in sdp.split('\n') {
        let line = ou_config::js::trim(raw_line.strip_suffix('\r').unwrap_or(raw_line));

        if line.starts_with("m=") {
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

        if in_audio_section {
            if let Some((pt, name)) = match_rtpmap(line) {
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
    let (codec, codec_payload_type) = media_payload_types
        .iter()
        .find_map(|pt| {
            if *pt == 0.0 {
                Some((NegotiatedCodec::Pcmu, 0))
            } else if *pt == 8.0 {
                Some((NegotiatedCodec::Pcma, 8))
            } else {
                None
            }
        })
        .unwrap_or((NegotiatedCodec::Pcmu, 0));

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
    fn keys_decode_up_to_the_padding() {
        assert_eq!(decode_base64_loosely("AAAA=BBBB"), vec![0, 0, 0]);
        assert_eq!(decode_base64_loosely("TWE"), b"Ma".to_vec());
    }
}
