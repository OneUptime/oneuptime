//! RFC 3711 SRTP with SDES keys (`SrtpContext.ts`): AES_CM_128_HMAC_SHA1_80
//! and AES_CM_128_HMAC_SHA1_32.
//!
//!   - Section 4.3.1: the AES-CM key derivation (key derivation rate 0)
//!   - Section 4.1.1: AES-128 counter mode for the payload
//!   - Section 4.2.1: HMAC-SHA1, cut to 80 or 32 bits, over header and payload
//!   - Section 3.3.1 / Appendix A: the rollover counter and a 64-packet replay window

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use subtle::ConstantTimeEq;

use crate::GatewayError;

/// The two SDES suites the gateway offers and accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrtpCryptoSuite {
    AesCm128HmacSha1_80,
    AesCm128HmacSha1_32,
}

impl SrtpCryptoSuite {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AesCm128HmacSha1_80 => "AES_CM_128_HMAC_SHA1_80",
            Self::AesCm128HmacSha1_32 => "AES_CM_128_HMAC_SHA1_32",
        }
    }

    /// The suite named exactly so (`isSupportedSrtpSuite`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "AES_CM_128_HMAC_SHA1_80" => Some(Self::AesCm128HmacSha1_80),
            "AES_CM_128_HMAC_SHA1_32" => Some(Self::AesCm128HmacSha1_32),
            _ => None,
        }
    }

    /// The authentication tag's length in bytes (`getAuthTagLength`).
    pub fn auth_tag_length(self) -> usize {
        match self {
            Self::AesCm128HmacSha1_80 => 10,
            Self::AesCm128HmacSha1_32 => 4,
        }
    }
}

/// `SIP_SRTP_MODE`: plain RTP, SRTP when the peer offers or accepts it, or
/// SRTP only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SipSrtpMode {
    #[default]
    Off,
    Optional,
    Required,
}

impl SipSrtpMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Optional => "optional",
            Self::Required => "required",
        }
    }

    /// `required` or `optional` in any case; anything else is `off`.
    pub fn parse_lenient(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "required" => Self::Required,
            "optional" => Self::Optional,
            _ => Self::Off,
        }
    }
}

pub const SRTP_MASTER_KEY_LENGTH: usize = 16;
pub const SRTP_MASTER_SALT_LENGTH: usize = 14;
pub const SRTP_KEY_MATERIAL_LENGTH: usize = SRTP_MASTER_KEY_LENGTH + SRTP_MASTER_SALT_LENGTH;

const LABEL_SRTP_ENCRYPTION: u8 = 0x00;
const LABEL_SRTP_AUTH: u8 = 0x01;
const LABEL_SRTP_SALT: u8 = 0x02;

const REPLAY_WINDOW_SIZE: i128 = 64;

/// The session keys a master key and salt derive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrtpSessionKeys {
    pub session_enc_key: [u8; 16],
    pub session_auth_key: [u8; 20],
    pub session_salt: [u8; 14],
}

/// Every SDES key in `text` (`inline:<key>`, any case) as
/// `inline:***REDACTED***` (`scrubSdpCryptoKeys`): what goes into a message
/// that leaves the gateway.
pub fn scrub_sdp_crypto_keys(text: &str) -> String {
    let is_key_char = |byte: u8| byte.is_ascii_alphanumeric() || b"+/=_-".contains(&byte);
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let mut copied = 0;
    while index < bytes.len() {
        let is_inline = bytes
            .get(index..index + 7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"inline:"));
        if is_inline {
            let key_end = bytes[index + 7..]
                .iter()
                .position(|byte| !is_key_char(*byte))
                .map_or(bytes.len(), |position| index + 7 + position);
            if key_end > index + 7 {
                out.push_str(&text[copied..index]);
                out.push_str("inline:***REDACTED***");
                index = key_end;
                copied = key_end;
                continue;
            }
        }
        index += 1;
    }
    out.push_str(&text[copied..]);
    out
}

/// AES-128 in counter mode, as Node's `aes-128-ctr` runs it: the 16-byte
/// counter block starts at `iv` and counts up as one big-endian number.
fn aes128_ctr(key: &[u8; 16], iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&(*key).into());
    let mut counter = u128::from_be_bytes(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut block = aes::Block::from(counter.to_be_bytes());
        cipher.encrypt_block(&mut block);
        out.extend(chunk.iter().zip(block.iter()).map(|(byte, key)| byte ^ key));
        counter = counter.wrapping_add(1);
    }
    out
}

fn fixed<const N: usize>(bytes: &[u8], what: &str) -> Result<[u8; N], GatewayError> {
    bytes
        .try_into()
        .map_err(|_| GatewayError::Message(format!("SRTP {what} must be {N} bytes.")))
}

/// The RFC 3711 section 4.3.1 key derivation, at a key derivation rate of 0
/// (`deriveSrtpKey`): `output_length` bytes for `label` at index `r`.
pub fn derive_srtp_key(
    master_key: &[u8],
    master_salt: &[u8],
    label: u8,
    output_length: usize,
    r: u64,
) -> Result<Vec<u8>, GatewayError> {
    let key: [u8; SRTP_MASTER_KEY_LENGTH] = fixed(master_key, "master key")?;
    let salt: [u8; SRTP_MASTER_SALT_LENGTH] = fixed(master_salt, "master salt")?;

    // key_id = label || r (48 bits): seven bytes.
    let r_bytes = r.to_be_bytes();
    let key_id = [
        label, r_bytes[2], r_bytes[3], r_bytes[4], r_bytes[5], r_bytes[6], r_bytes[7],
    ];

    // x = salt XOR (7 zero bytes || key_id); IV = x || 0x0000.
    let mut iv = [0_u8; 16];
    iv[..SRTP_MASTER_SALT_LENGTH].copy_from_slice(&salt);
    for (slot, id) in iv[7..14].iter_mut().zip(key_id) {
        *slot ^= id;
    }
    Ok(aes128_ctr(&key, iv, &vec![0_u8; output_length]))
}

/// The encryption key, authentication key and salt of a session (`deriveSrtpSessionKeys`).
pub fn derive_srtp_session_keys(
    master_key: &[u8],
    master_salt: &[u8],
) -> Result<SrtpSessionKeys, GatewayError> {
    let enc = derive_srtp_key(master_key, master_salt, LABEL_SRTP_ENCRYPTION, 16, 0)?;
    let auth = derive_srtp_key(master_key, master_salt, LABEL_SRTP_AUTH, 20, 0)?;
    let salt = derive_srtp_key(master_key, master_salt, LABEL_SRTP_SALT, 14, 0)?;
    Ok(SrtpSessionKeys {
        session_enc_key: fixed(&enc, "session key")?,
        session_auth_key: fixed(&auth, "session authentication key")?,
        session_salt: fixed(&salt, "session salt")?,
    })
}

/// The RFC 3711 section 4.1.1 counter block of a packet (`buildAesCmIv`):
/// `(salt * 2^16) XOR (SSRC * 2^64) XOR (index * 2^16)`, index = ROC || SEQ.
pub fn build_aes_cm_iv(session_salt: &[u8], ssrc: u32, roc: u32, seq: u16) -> [u8; 16] {
    let mut iv = [0_u8; 16];
    for (slot, byte) in iv
        .iter_mut()
        .zip(session_salt.iter().take(SRTP_MASTER_SALT_LENGTH))
    {
        *slot = *byte;
    }
    for (slot, byte) in iv[4..8].iter_mut().zip(ssrc.to_be_bytes()) {
        *slot ^= byte;
    }
    for (slot, byte) in iv[8..12].iter_mut().zip(roc.to_be_bytes()) {
        *slot ^= byte;
    }
    for (slot, byte) in iv[12..14].iter_mut().zip(seq.to_be_bytes()) {
        *slot ^= byte;
    }
    iv
}

/// Encrypts or decrypts a payload (`aesCmCrypt`).
pub fn aes_cm_crypt(
    session_enc_key: &[u8; 16],
    session_salt: &[u8],
    ssrc: u32,
    roc: u32,
    seq: u16,
    payload: &[u8],
) -> Vec<u8> {
    if payload.is_empty() {
        return Vec::new();
    }
    aes128_ctr(
        session_enc_key,
        build_aes_cm_iv(session_salt, ssrc, roc, seq),
        payload,
    )
}

/// The length of an RTP packet's header, its CSRCs and extension included;
/// `None` when it is no RTP version 2 packet.
pub(crate) fn rtp_header_length(packet: &[u8]) -> Option<usize> {
    if packet.len() < 12 {
        return None;
    }
    let first = packet[0];
    if (first >> 6) & 0x03 != 2 {
        return None;
    }
    let csrc_count = usize::from(first & 0x0f);
    let has_extension = first & 0x10 != 0;
    let mut offset = 12 + csrc_count * 4;
    if offset > packet.len() {
        return None;
    }
    if has_extension {
        if offset + 4 > packet.len() {
            return None;
        }
        let words = usize::from(u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]));
        offset += 4 + words * 4;
        if offset > packet.len() {
            return None;
        }
    }
    Some(offset)
}

fn sequence_of(packet: &[u8]) -> u16 {
    u16::from_be_bytes([packet[2], packet[3]])
}

fn ssrc_of(packet: &[u8]) -> u32 {
    u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]])
}

/// One direction's SRTP state (`SrtpContext`): its keys, its rollover
/// counter and highest sequence number, and its replay window.
#[derive(Debug, Clone)]
pub struct SrtpContext {
    pub suite: SrtpCryptoSuite,
    auth_tag_len: usize,
    session_keys: SrtpSessionKeys,
    initialized: bool,
    roc: u32,
    s_l: u16,
    replay_window: u64,
}

impl SrtpContext {
    pub fn new(
        suite: SrtpCryptoSuite,
        master_key: &[u8],
        master_salt: &[u8],
        initial_roc: Option<u32>,
    ) -> Result<Self, GatewayError> {
        Ok(Self {
            suite,
            auth_tag_len: suite.auth_tag_length(),
            session_keys: derive_srtp_session_keys(master_key, master_salt)?,
            initialized: false,
            roc: initial_roc.unwrap_or_default(),
            s_l: 0,
            replay_window: 0,
        })
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn roc(&self) -> u32 {
        self.roc
    }

    fn compute_auth_tag(&self, authenticated: &[u8], roc: u32) -> Vec<u8> {
        let Ok(mut mac) = <Hmac<Sha1> as Mac>::new_from_slice(&self.session_keys.session_auth_key)
        else {
            // HMAC takes a key of any length.
            return Vec::new();
        };
        mac.update(authenticated);
        mac.update(&roc.to_be_bytes());
        let mut tag = mac.finalize().into_bytes().to_vec();
        tag.truncate(self.auth_tag_len);
        tag
    }

    /// Encrypts an RTP packet's payload and appends its authentication tag (`protect`).
    pub fn protect(&mut self, rtp_packet: &[u8]) -> Result<Vec<u8>, GatewayError> {
        let header_len = rtp_header_length(rtp_packet).ok_or_else(|| {
            GatewayError::Message("Invalid RTP packet header for SRTP protect.".to_string())
        })?;
        let seq = sequence_of(rtp_packet);
        let ssrc = ssrc_of(rtp_packet);

        let mut packet_roc = self.roc;
        let (s, s_l) = (u32::from(seq), u32::from(self.s_l));
        if !self.initialized {
            self.initialized = true;
            self.s_l = seq;
        } else if s < s_l && s_l - s > 0x8000 {
            // The 16-bit sequence number rolled over 65535 -> 0.
            packet_roc = self.roc.wrapping_add(1);
            self.roc = packet_roc;
            self.s_l = seq;
        } else if s > s_l && s - s_l <= 0x8000 {
            self.s_l = seq;
        } else if s > s_l && s - s_l > 0x8000 && self.roc > 0 {
            // Sent late, from before the last rollover.
            packet_roc = self.roc - 1;
        }

        let header = &rtp_packet[..header_len];
        let encrypted = aes_cm_crypt(
            &self.session_keys.session_enc_key,
            &self.session_keys.session_salt,
            ssrc,
            packet_roc,
            seq,
            &rtp_packet[header_len..],
        );
        let mut out = Vec::with_capacity(rtp_packet.len() + self.auth_tag_len);
        out.extend_from_slice(header);
        out.extend_from_slice(&encrypted);
        let tag = self.compute_auth_tag(&out, packet_roc);
        out.extend_from_slice(&tag);
        Ok(out)
    }

    /// Checks an SRTP packet's tag and replay window, then decrypts it
    /// (`unprotect`): `None` for a packet that fails authentication, was seen
    /// before, is older than the window, or is not one.
    pub fn unprotect(&mut self, srtp_packet: &[u8]) -> Option<Vec<u8>> {
        if srtp_packet.len() < 12 + self.auth_tag_len {
            return None;
        }
        let split = srtp_packet.len() - self.auth_tag_len;
        let (authenticated, received_tag) = srtp_packet.split_at(split);
        let header_len = rtp_header_length(authenticated)?;
        let seq = sequence_of(authenticated);
        let ssrc = ssrc_of(authenticated);

        // RFC 3711 Appendix A: the rollover counter this packet was sent with.
        let mut candidate_roc = self.roc;
        if self.initialized {
            let (s, s_l) = (i64::from(seq), i64::from(self.s_l));
            if s_l < 0x8000 {
                if s - s_l > 0x8000 {
                    if self.roc == 0 {
                        return None;
                    }
                    candidate_roc = self.roc - 1;
                }
            } else if s_l - 0x8000 > s {
                candidate_roc = self.roc.wrapping_add(1);
            }
        }

        let candidate_index = (i128::from(candidate_roc) << 16) | i128::from(seq);
        let highest_index = (i128::from(self.roc) << 16) | i128::from(self.s_l);

        let mut delta: i128 = 0;
        if self.initialized {
            delta = candidate_index - highest_index;
            if delta <= -REPLAY_WINDOW_SIZE {
                // Older than the 64-packet window.
                return None;
            }
            if delta <= 0 {
                let bit = u32::try_from(-delta).unwrap_or(63);
                if self.replay_window & (1_u64 << bit) != 0 {
                    // Seen before.
                    return None;
                }
            }
        }

        // The tag is checked before anything is decrypted or remembered.
        let expected = self.compute_auth_tag(authenticated, candidate_roc);
        if expected.len() != received_tag.len() || !bool::from(expected.ct_eq(received_tag)) {
            return None;
        }

        if !self.initialized {
            self.initialized = true;
            self.roc = candidate_roc;
            self.s_l = seq;
            self.replay_window = 1;
        } else if delta > 0 {
            if delta >= REPLAY_WINDOW_SIZE {
                self.replay_window = 1;
            } else {
                let shift = u32::try_from(delta).unwrap_or_default();
                self.replay_window = (self.replay_window << shift) | 1;
            }
            self.roc = candidate_roc;
            self.s_l = seq;
        } else {
            let bit = u32::try_from(-delta).unwrap_or_default();
            self.replay_window |= 1_u64 << bit;
        }

        let decrypted = aes_cm_crypt(
            &self.session_keys.session_enc_key,
            &self.session_keys.session_salt,
            ssrc,
            candidate_roc,
            seq,
            &authenticated[header_len..],
        );
        let mut out = Vec::with_capacity(authenticated.len());
        out.extend_from_slice(&authenticated[..header_len]);
        out.extend_from_slice(&decrypted);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `value` names a supported suite exactly (`isSupportedSrtpSuite`).
    fn is_supported_srtp_suite(value: &str) -> bool {
        SrtpCryptoSuite::parse(value).is_some()
    }

    impl SrtpContext {
        fn session_keys(&self) -> &SrtpSessionKeys {
            &self.session_keys
        }
    }

    #[test]
    fn scrubs_every_inline_key() {
        assert_eq!(
            scrub_sdp_crypto_keys("a=crypto:1 X inline:abc+/=_-|2^20 and INLINE:zz end inline: x"),
            "a=crypto:1 X inline:***REDACTED***|2^20 and inline:***REDACTED*** end inline: x"
        );
        assert_eq!(scrub_sdp_crypto_keys(""), "");
    }

    #[test]
    fn modes_read_leniently() {
        assert_eq!(
            SipSrtpMode::parse_lenient("REQUIRED"),
            SipSrtpMode::Required
        );
        assert_eq!(
            SipSrtpMode::parse_lenient("optional"),
            SipSrtpMode::Optional
        );
        assert_eq!(SipSrtpMode::parse_lenient(" required"), SipSrtpMode::Off);
        assert!(!is_supported_srtp_suite("aes_cm_128_hmac_sha1_80"));
    }

    #[test]
    fn rtp_header_length_rejects_malformed_and_parses_csrc_and_extensions() {
        assert_eq!(rtp_header_length(&[0x80; 11]), None);
        // Wrong RTP version (v=1 instead of v=2).
        assert_eq!(rtp_header_length(&[0x40; 12]), None);
        // CSRC count claims 2 CSRCs (20 bytes) but packet only has 16 bytes.
        let mut short_csrc = [0_u8; 16];
        short_csrc[0] = 0x82;
        assert_eq!(rtp_header_length(&short_csrc), None);
        // Extension flag set, but fewer than 4 bytes remain after fixed header.
        let mut short_ext = [0_u8; 14];
        short_ext[0] = 0x90;
        assert_eq!(rtp_header_length(&short_ext), None);
        // Extension header declares 2 words (8 bytes) beyond packet end.
        let mut truncated_ext = [0_u8; 18];
        truncated_ext[0] = 0x90;
        truncated_ext[14] = 0;
        truncated_ext[15] = 2;
        assert_eq!(rtp_header_length(&truncated_ext), None);
        // Valid 1 CSRC + 1-word extension -> 12 + 4 + 4 + 4 = 24 bytes.
        let mut valid = [0_u8; 28];
        valid[0] = 0x91;
        valid[18] = 0;
        valid[19] = 1;
        assert_eq!(rtp_header_length(&valid), Some(24));
    }

    #[test]
    fn srtp_context_handles_roc_rollover_late_packets_replay_window_and_invalid_inputs(
    ) -> Result<(), GatewayError> {
        let key = [0x11_u8; 16];
        let salt = [0x22_u8; 14];
        let mut sender = SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
        let mut receiver =
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
        assert_eq!(sender.session_keys().session_enc_key.len(), 16);
        assert_eq!(sender.roc(), 0);
        assert!(sender.protect(&[0x40; 12]).is_err());
        assert!(receiver.unprotect(&[0x80; 15]).is_none());

        let make_rtp = |seq: u16, byte: u8| -> Vec<u8> {
            let mut pkt = vec![0x80, 0x00, 0, 0, 0, 0, 0, 160, 0x12, 0x34, 0x56, 0x78];
            pkt[2..4].copy_from_slice(&seq.to_be_bytes());
            pkt.extend_from_slice(&[byte; 20]);
            pkt
        };

        // Start near 65535 and roll over to 0 -> ROC increments from 0 to 1.
        let p_65534 = make_rtp(65_534, 0xaa);
        let p_65535 = make_rtp(65_535, 0xbb);
        let p_0 = make_rtp(0, 0xcc);
        let p_1 = make_rtp(1, 0xdd);

        let e_65535 = sender.protect(&p_65535)?;
        let e_0 = sender.protect(&p_0)?;
        assert_eq!(sender.roc(), 1);
        // Protect a late packet from before the rollover (seq 65534 while s_l=0, roc=1).
        let e_65534 = sender.protect(&p_65534)?;
        let e_1 = sender.protect(&p_1)?;

        assert_eq!(receiver.unprotect(&e_65535), Some(p_65535.clone()));
        assert_eq!(receiver.unprotect(&e_0), Some(p_0.clone()));
        assert_eq!(receiver.roc(), 1);
        // Late packet from previous ROC unprotects cleanly.
        assert_eq!(receiver.unprotect(&e_65534), Some(p_65534.clone()));
        // Replay of seq 0 must be rejected.
        assert_eq!(receiver.unprotect(&e_0), None);
        // Advance beyond 64-packet replay window and reject stale packet.
        let p_100 = make_rtp(100, 0xee);
        let e_100 = sender.protect(&p_100)?;
        assert_eq!(receiver.unprotect(&e_100), Some(p_100));
        assert_eq!(receiver.unprotect(&e_1), None);

        // Fresh receiver at ROC=0 receiving seq 10 first then seq 65530 (>0x8000 ahead at roc=0) rejects.
        let mut fresh_rx =
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
        let mut fresh_tx =
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
        let e_10 = fresh_tx.protect(&make_rtp(10, 1))?;
        assert!(fresh_rx.unprotect(&e_10).is_some());
        let mut other_tx =
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key, &salt, None)?;
        let e_65530 = other_tx.protect(&make_rtp(65_530, 2))?;
        assert_eq!(fresh_rx.unprotect(&e_65530), None);

        // Tampered auth tag rejected.
        let mut tampered = e_10;
        if let Some(last) = tampered.last_mut() {
            *last ^= 0xff;
        }
        assert_eq!(fresh_rx.unprotect(&tampered), None);

        // Derive key errors on wrong key/salt lengths.
        assert!(derive_srtp_session_keys(&[0_u8; 8], &salt).is_err());
        assert!(derive_srtp_session_keys(&key, &[0_u8; 8]).is_err());
        Ok(())
    }
}
