//! Pure-Rust NTLMv2 HTTP authentication helper for WinRM / WS-Man
//! (`packages/Probe/Utils/Host/NtlmAuth.ts` at `9d77202ce4e`).
//!
//! Implements RFC 1320 MD4 in pure safe Rust so NTLMv2 works without OpenSSL
//! legacy providers or native dependencies. Credentials are used strictly in memory.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use md5::Md5;
use rand::RngCore;

type HmacMd5 = Hmac<Md5>;

const NTLM_SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

// Negotiate Unicode | Negotiate NTLM | Negotiate Extended Session Security (NTLMv2) | Request Target
const NTLM_TYPE1_FLAGS: u32 = 0x0000_0001 | 0x0000_0004 | 0x0000_0200 | 0x0008_0000;
const NTLM_TYPE3_FLAGS: u32 = 0x0000_0001 | 0x0000_0200 | 0x0008_0000;

/// RFC 1320 MD4 digest (used strictly to compute the NTLM NT password hash
/// `MD4(UTF16LE(password))` per MS-NLMP §3.3.2).
pub fn md4(input: &[u8]) -> [u8; 16] {
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let pad_zero_bytes = (55 + 64 - (input.len() % 64)) % 64;
    let mut padded = Vec::with_capacity(input.len() + 1 + pad_zero_bytes + 8);
    padded.extend_from_slice(input);
    padded.push(0x80);
    padded.resize(padded.len() + pad_zero_bytes, 0);
    padded.extend_from_slice(&bit_len.to_le_bytes());

    let mut a: u32 = 0x6745_2301;
    let mut b: u32 = 0xEFCD_AB89;
    let mut c: u32 = 0x98BA_DCFE;
    let mut d: u32 = 0x1032_5476;

    const R1: [(usize, u32); 16] = [
        (0, 3),
        (1, 7),
        (2, 11),
        (3, 19),
        (4, 3),
        (5, 7),
        (6, 11),
        (7, 19),
        (8, 3),
        (9, 7),
        (10, 11),
        (11, 19),
        (12, 3),
        (13, 7),
        (14, 11),
        (15, 19),
    ];
    const R2: [(usize, u32); 16] = [
        (0, 3),
        (4, 5),
        (8, 9),
        (12, 13),
        (1, 3),
        (5, 5),
        (9, 9),
        (13, 13),
        (2, 3),
        (6, 5),
        (10, 9),
        (14, 13),
        (3, 3),
        (7, 5),
        (11, 9),
        (15, 13),
    ];
    const R3: [(usize, u32); 16] = [
        (0, 3),
        (8, 9),
        (4, 11),
        (12, 15),
        (2, 3),
        (10, 9),
        (6, 11),
        (14, 15),
        (1, 3),
        (9, 9),
        (5, 11),
        (13, 15),
        (3, 3),
        (11, 9),
        (7, 11),
        (15, 15),
    ];

    for chunk in padded.as_chunks::<64>().0 {
        let mut x = [0u32; 16];
        for (i, word) in x.iter_mut().enumerate() {
            let start = i * 4;
            *word = u32::from_le_bytes([
                chunk[start],
                chunk[start + 1],
                chunk[start + 2],
                chunk[start + 3],
            ]);
        }

        let (aa, bb, cc, dd) = (a, b, c, d);

        for (k, s) in R1 {
            let f = (b & c) | ((!b) & d);
            let next = a.wrapping_add(f).wrapping_add(x[k]).rotate_left(s);
            a = d;
            d = c;
            c = b;
            b = next;
        }

        for (k, s) in R2 {
            let g = (b & c) | (b & d) | (c & d);
            let next = a
                .wrapping_add(g)
                .wrapping_add(x[k])
                .wrapping_add(0x5A82_7999)
                .rotate_left(s);
            a = d;
            d = c;
            c = b;
            b = next;
        }

        for (k, s) in R3 {
            let h = b ^ c ^ d;
            let next = a
                .wrapping_add(h)
                .wrapping_add(x[k])
                .wrapping_add(0x6ED9_EBA1)
                .rotate_left(s);
            a = d;
            d = c;
            c = b;
            b = next;
        }

        a = a.wrapping_add(aa);
        b = b.wrapping_add(bb);
        c = c.wrapping_add(cc);
        d = d.wrapping_add(dd);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a.to_le_bytes());
    out[4..8].copy_from_slice(&b.to_le_bytes());
    out[8..12].copy_from_slice(&c.to_le_bytes());
    out[12..16].copy_from_slice(&d.to_le_bytes());
    out
}

fn hmac_md5(key: &[u8], data: &[u8]) -> [u8; 16] {
    // HMAC-MD5 accepts arbitrary key lengths.
    let mut mac = match HmacMd5::new_from_slice(key) {
        Ok(m) => m,
        Err(_) => unreachable!("HMAC-MD5 accepts any key length"),
    };
    mac.update(data);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes);
    out
}

fn utf16le(value: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() * 2);
    for code_unit in value.encode_utf16() {
        out.extend_from_slice(&code_unit.to_le_bytes());
    }
    out
}

fn write_security_buffer(target: &mut [u8], offset: usize, length: usize, data_offset: usize) {
    let len16 = u16::try_from(length).unwrap_or(u16::MAX);
    let off32 = u32::try_from(data_offset).unwrap_or(u32::MAX);
    target[offset..offset + 2].copy_from_slice(&len16.to_le_bytes());
    target[offset + 2..offset + 4].copy_from_slice(&len16.to_le_bytes());
    target[offset + 4..offset + 8].copy_from_slice(&off32.to_le_bytes());
}

/// Parsed NTLM Type 2 (`CHALLENGE_MESSAGE`) fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtlmType2Challenge {
    /// 8-byte server challenge nonce.
    pub server_challenge: [u8; 8],
    /// Server negotiate flags.
    pub flags: u32,
    /// Server target name.
    pub target_name: String,
    /// Raw AV_PAIR target info bytes.
    pub target_info: Vec<u8>,
}

/// Builds an `"NTLM <base64>"` Type 1 Negotiate `Authorization` header value.
pub fn create_ntlm_type1_header(domain: Option<&str>, workstation: Option<&str>) -> String {
    let domain_bytes: Vec<u8> = domain
        .unwrap_or("")
        .to_ascii_uppercase()
        .bytes()
        .map(|b| if b.is_ascii() { b } else { b'?' })
        .collect();
    let workstation_bytes: Vec<u8> = workstation
        .filter(|s| !s.is_empty())
        .unwrap_or("ONEUPTIME")
        .to_ascii_uppercase()
        .bytes()
        .map(|b| if b.is_ascii() { b } else { b'?' })
        .collect();

    let header_size = 32usize;
    let total_size = header_size + domain_bytes.len() + workstation_bytes.len();
    let mut buf = vec![0u8; total_size];

    buf[0..8].copy_from_slice(NTLM_SIGNATURE);
    buf[8..12].copy_from_slice(&1u32.to_le_bytes());

    let mut flags = NTLM_TYPE1_FLAGS;
    if !domain_bytes.is_empty() {
        flags |= 0x0000_1000; // NTLMSSP_NEGOTIATE_OEM_DOMAIN_SUPPLIED
    }
    if !workstation_bytes.is_empty() {
        flags |= 0x0000_2000; // NTLMSSP_NEGOTIATE_OEM_WORKSTATION_SUPPLIED
    }
    buf[12..16].copy_from_slice(&flags.to_le_bytes());
    write_security_buffer(&mut buf, 16, domain_bytes.len(), header_size);
    write_security_buffer(
        &mut buf,
        24,
        workstation_bytes.len(),
        header_size + domain_bytes.len(),
    );

    buf[header_size..header_size + domain_bytes.len()].copy_from_slice(&domain_bytes);
    buf[header_size + domain_bytes.len()..].copy_from_slice(&workstation_bytes);

    format!("NTLM {}", STANDARD.encode(&buf))
}

/// Extracts the base64 NTLM challenge token from `WWW-Authenticate` header values.
pub fn extract_ntlm_token_from_headers(www_authenticate: &[String]) -> Option<String> {
    for header in www_authenticate {
        for part in header.split(',') {
            let trimmed = part.trim();
            let is_ntlm = |scheme: &str| scheme.eq_ignore_ascii_case("NTLM ");
            if trimmed.get(..5).is_some_and(is_ntlm) {
                let token = trimmed[5..].trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

/// Parses an NTLM Type 2 Challenge from `WWW-Authenticate` response header values.
pub fn parse_ntlm_type2_headers(www_authenticate: &[String]) -> Option<NtlmType2Challenge> {
    let token = extract_ntlm_token_from_headers(www_authenticate)?;
    let buf = STANDARD.decode(token.as_bytes()).ok()?;
    if buf.len() < 32 || &buf[0..8] != NTLM_SIGNATURE {
        return None;
    }
    let message_type = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    if message_type != 2 {
        return None;
    }

    let target_name_len = usize::from(u16::from_le_bytes([buf[12], buf[13]]));
    let target_name_offset = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) as usize;
    let flags = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
    let mut server_challenge = [0u8; 8];
    server_challenge.copy_from_slice(&buf[24..32]);

    let target_name =
        if target_name_len > 0 && target_name_offset.saturating_add(target_name_len) <= buf.len() {
            let slice = &buf[target_name_offset..target_name_offset + target_name_len];
            if (flags & 0x0000_0001) != 0 {
                let units: Vec<u16> = slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&units)
            } else {
                String::from_utf8_lossy(slice).into_owned()
            }
        } else {
            String::new()
        };

    let target_info = if buf.len() >= 48 {
        let len = usize::from(u16::from_le_bytes([buf[40], buf[41]]));
        let offset = u32::from_le_bytes([buf[44], buf[45], buf[46], buf[47]]) as usize;
        if len > 0 && offset.saturating_add(len) <= buf.len() {
            buf[offset..offset + len].to_vec()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    Some(NtlmType2Challenge {
        server_challenge,
        flags,
        target_name,
        target_info,
    })
}

fn windows_file_time(now_ms: i64) -> [u8; 8] {
    // 100-nanosecond intervals since January 1, 1601 UTC.
    const EPOCH_DIFF_MS: i128 = 11_644_473_600_000;
    let ticks = (i128::from(now_ms) + EPOCH_DIFF_MS).max(0) * 10_000;
    let ticks_u64 = u64::try_from(ticks).unwrap_or(u64::MAX);
    ticks_u64.to_le_bytes()
}

/// Splits `DOMAIN\user` into `(domain, username)`, preferring an explicit domain if supplied.
pub fn split_domain_and_username(
    raw_username: &str,
    explicit_domain: Option<&str>,
) -> (String, String) {
    let trimmed_user = raw_username.trim();
    let explicit = explicit_domain.unwrap_or("").trim();

    if let Some(slash_idx) = trimmed_user.find('\\') {
        let domain = if explicit.is_empty() {
            trimmed_user[..slash_idx].to_string()
        } else {
            explicit.to_string()
        };
        let username = trimmed_user[slash_idx + 1..].to_string();
        return (domain, username);
    }

    (explicit.to_string(), trimmed_user.to_string())
}

/// Parameters for [`create_ntlm_type3_header`].
#[derive(Clone)]
pub struct NtlmType3Params<'a> {
    /// Raw username (may contain `DOMAIN\user`).
    pub username: &'a str,
    /// Plaintext password (never logged).
    pub password: &'a str,
    /// Optional explicit AD domain.
    pub domain: Option<&'a str>,
    /// Optional workstation name (default `"ONEUPTIME"`).
    pub workstation: Option<&'a str>,
    /// Parsed server Type 2 challenge.
    pub challenge: &'a NtlmType2Challenge,
    /// Optional deterministic 8-byte client challenge (for tests).
    pub client_challenge: Option<[u8; 8]>,
    /// Current timestamp in Unix milliseconds.
    pub now_ms: i64,
}

impl std::fmt::Debug for NtlmType3Params<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NtlmType3Params")
            .field("username", &self.username)
            .field("domain", &self.domain)
            .field("workstation", &self.workstation)
            .finish()
    }
}

/// Builds an `"NTLM <base64>"` Type 3 Authenticate `Authorization` header value.
pub fn create_ntlm_type3_header(params: &NtlmType3Params<'_>) -> String {
    let (domain, username) = split_domain_and_username(params.username, params.domain);
    let workstation = params
        .workstation
        .filter(|s| !s.is_empty())
        .unwrap_or("ONEUPTIME")
        .to_ascii_uppercase();

    let nt_hash = md4(&utf16le(params.password));
    let user_dom_utf16 = utf16le(&format!("{}{}", username.to_uppercase(), domain));
    let ntlmv2_key = hmac_md5(&nt_hash, &user_dom_utf16);

    let client_challenge = params.client_challenge.unwrap_or_else(|| {
        let mut bytes = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut bytes);
        bytes
    });
    let timestamp = windows_file_time(params.now_ms);

    // NTLMv2 client blob (MS-NLMP §3.3.2)
    let mut temp_blob = Vec::with_capacity(28 + params.challenge.target_info.len() + 4);
    temp_blob.push(1); // RespType
    temp_blob.push(1); // HiRespType
    temp_blob.extend_from_slice(&0u16.to_le_bytes()); // Reserved1
    temp_blob.extend_from_slice(&0u32.to_le_bytes()); // Reserved2
    temp_blob.extend_from_slice(&timestamp);
    temp_blob.extend_from_slice(&client_challenge);
    temp_blob.extend_from_slice(&0u32.to_le_bytes()); // Reserved3
    temp_blob.extend_from_slice(&params.challenge.target_info);
    temp_blob.extend_from_slice(&[0u8; 4]); // Trailer

    let mut nt_input = Vec::with_capacity(8 + temp_blob.len());
    nt_input.extend_from_slice(&params.challenge.server_challenge);
    nt_input.extend_from_slice(&temp_blob);
    let nt_proof_str = hmac_md5(&ntlmv2_key, &nt_input);

    let mut nt_response = Vec::with_capacity(16 + temp_blob.len());
    nt_response.extend_from_slice(&nt_proof_str);
    nt_response.extend_from_slice(&temp_blob);

    let mut lm_input = [0u8; 16];
    lm_input[0..8].copy_from_slice(&params.challenge.server_challenge);
    lm_input[8..16].copy_from_slice(&client_challenge);
    let lm_proof = hmac_md5(&ntlmv2_key, &lm_input);

    let mut lm_response = Vec::with_capacity(24);
    lm_response.extend_from_slice(&lm_proof);
    lm_response.extend_from_slice(&client_challenge);

    let domain_buf = utf16le(&domain);
    let user_buf = utf16le(&username);
    let workstation_buf = utf16le(&workstation);

    let header_size = 64usize;
    let domain_offset = header_size;
    let user_offset = domain_offset + domain_buf.len();
    let workstation_offset = user_offset + user_buf.len();
    let lm_offset = workstation_offset + workstation_buf.len();
    let nt_offset = lm_offset + lm_response.len();
    let session_key_offset = nt_offset + nt_response.len();

    let mut buf = vec![0u8; session_key_offset];
    buf[0..8].copy_from_slice(NTLM_SIGNATURE);
    buf[8..12].copy_from_slice(&3u32.to_le_bytes());

    write_security_buffer(&mut buf, 12, lm_response.len(), lm_offset);
    write_security_buffer(&mut buf, 20, nt_response.len(), nt_offset);
    write_security_buffer(&mut buf, 28, domain_buf.len(), domain_offset);
    write_security_buffer(&mut buf, 36, user_buf.len(), user_offset);
    write_security_buffer(&mut buf, 44, workstation_buf.len(), workstation_offset);
    write_security_buffer(&mut buf, 52, 0, session_key_offset);
    buf[60..64].copy_from_slice(&NTLM_TYPE3_FLAGS.to_le_bytes());

    buf[domain_offset..user_offset].copy_from_slice(&domain_buf);
    buf[user_offset..workstation_offset].copy_from_slice(&user_buf);
    buf[workstation_offset..lm_offset].copy_from_slice(&workstation_buf);
    buf[lm_offset..nt_offset].copy_from_slice(&lm_response);
    buf[nt_offset..session_key_offset].copy_from_slice(&nt_response);

    format!("NTLM {}", STANDARD.encode(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md4_matches_rfc_1320_test_vectors() {
        assert_eq!(hex::encode(md4(b"")), "31d6cfe0d16ae931b73c59d7e0c089c0");
        assert_eq!(hex::encode(md4(b"a")), "bde52cb31de33e46245e05fbdbd6fb24");
        assert_eq!(hex::encode(md4(b"abc")), "a448017aaf21d8525fc10ae87aa6729d");
        assert_eq!(
            hex::encode(md4(b"message digest")),
            "d9130a8164549fe818874806e1c7014b"
        );
        assert_eq!(
            hex::encode(md4(b"abcdefghijklmnopqrstuvwxyz")),
            "d79e1c308aa5bbcdeea8ed63df412da9"
        );
    }

    #[test]
    fn builds_and_parses_ntlm_type1_type2_and_type3_messages() {
        let type1 = create_ntlm_type1_header(Some("CORP"), None);
        assert!(type1.starts_with("NTLM "));
        let decoded1 = STANDARD
            .decode(type1.trim_start_matches("NTLM ").as_bytes())
            .unwrap_or_default();
        assert_eq!(&decoded1[0..8], NTLM_SIGNATURE);
        assert_eq!(
            u32::from_le_bytes([decoded1[8], decoded1[9], decoded1[10], decoded1[11]]),
            1
        );

        // Build synthetic Type 2 challenge with target name and target info.
        let target_name = utf16le("CORP");
        let target_info = vec![0x02, 0x00, 0x04, 0x00, b'C', 0, b'O', 0, 0, 0, 0, 0];
        let mut msg2 = vec![0u8; 48 + target_name.len() + target_info.len()];
        msg2[0..8].copy_from_slice(NTLM_SIGNATURE);
        msg2[8..12].copy_from_slice(&2u32.to_le_bytes());
        write_security_buffer(&mut msg2, 12, target_name.len(), 48);
        msg2[20..24].copy_from_slice(&0x0000_0001u32.to_le_bytes());
        msg2[24..32].copy_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]);
        write_security_buffer(&mut msg2, 40, target_info.len(), 48 + target_name.len());
        msg2[48..48 + target_name.len()].copy_from_slice(&target_name);
        msg2[48 + target_name.len()..].copy_from_slice(&target_info);

        let challenge =
            parse_ntlm_type2_headers(&[format!("Negotiate, NTLM {}", STANDARD.encode(&msg2))])
                .unwrap_or_else(|| unreachable!());
        assert_eq!(challenge.target_name, "CORP");
        // Beside whatever else the header says.
        let beside_others = "Basic realm=\"Вход\", сервер, ntlm dG9rZW4=".to_string();
        assert_eq!(
            extract_ntlm_token_from_headers(&[beside_others]).as_deref(),
            Some("dG9rZW4=")
        );
        assert_eq!(challenge.target_info, target_info);
        assert_eq!(
            challenge.server_challenge,
            [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]
        );

        let type3 = create_ntlm_type3_header(&NtlmType3Params {
            username: "CORP\\alice",
            password: "Password123!",
            domain: None,
            workstation: Some("PROBE1"),
            challenge: &challenge,
            client_challenge: Some([0xAA; 8]),
            now_ms: 1_700_000_000_000,
        });
        assert!(type3.starts_with("NTLM "));
        let decoded3 = STANDARD
            .decode(type3.trim_start_matches("NTLM ").as_bytes())
            .unwrap_or_default();
        assert_eq!(&decoded3[0..8], NTLM_SIGNATURE);
        assert_eq!(
            u32::from_le_bytes([decoded3[8], decoded3[9], decoded3[10], decoded3[11]]),
            3
        );
        let nt_len = usize::from(u16::from_le_bytes([decoded3[20], decoded3[21]]));
        assert_eq!(nt_len, 16 + 28 + target_info.len() + 4);
    }
}
