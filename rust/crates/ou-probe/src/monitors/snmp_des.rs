//! Pure safe Rust FIPS 46-3 DES block cipher and RFC 3414 §8.1.1.1 SNMPv3 DES-CBC privacy.
//!
//! Zero `unsafe` code and zero external crypto dependencies: implements the standard 16-round
//! Feistel DES cipher (FIPS 46-3) in CBC mode for SNMPv3 `usmDESPrivProtocol` (`authPriv`).

use crate::monitors::snmp::SnmpError;

/// DES block size in bytes (64 bits).
pub(crate) const DES_BLOCK_SIZE: usize = 8;
/// Required localized privacy key length for RFC 3414 §8.1.1.1 DES privacy:
/// 8-byte DES key (`key[0..8]`) + 8-byte pre-IV (`key[8..16]`).
pub(crate) const SNMP_DES_KEY_LEN: usize = 16;

/// Initial Permutation (IP), 1-indexed MSB-first bit positions (FIPS 46-3).
const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

/// Final Permutation (IP^-1), 1-indexed MSB-first bit positions (FIPS 46-3).
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];

/// Permuted Choice 1 (PC-1): selects 56 key bits from 64-bit key (ignoring parity bits 8,16,...,64).
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];

/// Permuted Choice 2 (PC-2): compresses 56-bit shifted key to 48-bit round subkey.
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];

/// Key schedule left rotations per round (FIPS 46-3).
const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

/// Expansion E-table: expands 32-bit R half to 48 bits.
const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];

/// Permutation P: permutes 32-bit S-box output.
const P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];

/// The 8 FIPS 46-3 DES S-boxes, each 4 rows x 16 columns flattened to 64 entries.
const SBOX: [[u8; 64]; 8] = [
    // S1
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    // S2
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    // S3
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    // S4
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    // S5
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    // S6
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    // S7
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    // S8
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

/// Permutes `input` (of bit width `input_bits`, MSB-first) according to 1-indexed `table`.
fn permute(input: u64, input_bits: u32, table: &[u8]) -> u64 {
    let mut out = 0u64;
    for &pos in table {
        let shift = input_bits - u32::from(pos);
        out = (out << 1) | ((input >> shift) & 1);
    }
    out
}

/// Rotates a 28-bit key half left by `bits` (1 or 2).
fn rotl28(val: u32, bits: u32) -> u32 {
    const MASK28: u32 = (1 << 28) - 1;
    ((val << bits) | (val >> (28 - bits))) & MASK28
}

/// Generates the 16 48-bit round subkeys from a 64-bit DES key.
fn key_schedule(key: [u8; 8]) -> [u64; 16] {
    let key_u64 = u64::from_be_bytes(key);
    let cd = permute(key_u64, 64, &PC1);
    let mut c = ((cd >> 28) & 0x0fff_ffff) as u32;
    let mut d = (cd & 0x0fff_ffff) as u32;
    let mut subkeys = [0u64; 16];
    for (slot, &shift) in subkeys.iter_mut().zip(SHIFTS.iter()) {
        c = rotl28(c, shift);
        d = rotl28(d, shift);
        let combined = (u64::from(c) << 28) | u64::from(d);
        *slot = permute(combined, 56, &PC2);
    }
    subkeys
}

/// DES Feistel round function `f(R, K)`.
fn feistel(r: u32, subkey: u64) -> u32 {
    let expanded = permute(u64::from(r), 32, &E);
    let xored = expanded ^ subkey;
    let mut s_out = 0u32;
    for (i, sbox) in SBOX.iter().enumerate() {
        let chunk = ((xored >> (42 - i * 6)) & 0x3f) as usize;
        let row = ((chunk & 0x20) >> 4) | (chunk & 0x01);
        let col = (chunk >> 1) & 0x0f;
        let nibble = u32::from(sbox[row * 16 + col]);
        s_out = (s_out << 4) | nibble;
    }
    permute(u64::from(s_out), 32, &P) as u32
}

/// Applies the 16-round DES Feistel network with the given ordered subkeys.
fn des_crypt_block(block: [u8; 8], subkeys: &[u64; 16]) -> [u8; 8] {
    let ip = permute(u64::from_be_bytes(block), 64, &IP);
    let mut left = (ip >> 32) as u32;
    let mut right = (ip & 0xffff_ffff) as u32;
    for &k in subkeys {
        let next_right = left ^ feistel(right, k);
        left = right;
        right = next_right;
    }
    // Final swap: preoutput is (R16, L16).
    let preoutput = (u64::from(right) << 32) | u64::from(left);
    permute(preoutput, 64, &FP).to_be_bytes()
}

/// Encrypts a single 64-bit block with FIPS 46-3 DES.
#[cfg(test)]
pub fn des_encrypt_block(key: [u8; 8], block: [u8; 8]) -> [u8; 8] {
    let subkeys = key_schedule(key);
    des_crypt_block(block, &subkeys)
}

/// Decrypts a single 64-bit block with FIPS 46-3 DES.
#[cfg(test)]
pub fn des_decrypt_block(key: [u8; 8], block: [u8; 8]) -> [u8; 8] {
    let mut subkeys = key_schedule(key);
    subkeys.reverse();
    des_crypt_block(block, &subkeys)
}

/// Encrypts `plaintext` using FIPS 46-3 DES-CBC with PKCS#7 padding to an 8-byte boundary.
pub(crate) fn des_cbc_encrypt(key: [u8; 8], iv: [u8; 8], plaintext: &[u8]) -> Vec<u8> {
    let subkeys = key_schedule(key);
    let pad_len = DES_BLOCK_SIZE - (plaintext.len() % DES_BLOCK_SIZE);
    let mut padded = Vec::with_capacity(plaintext.len() + pad_len);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad_len, pad_len as u8);

    let mut out = Vec::with_capacity(padded.len());
    let mut prev = iv;
    let (blocks, _) = padded.as_chunks::<DES_BLOCK_SIZE>();
    for chunk in blocks {
        let mut xored = [0u8; DES_BLOCK_SIZE];
        for i in 0..DES_BLOCK_SIZE {
            xored[i] = chunk[i] ^ prev[i];
        }
        let ct = des_crypt_block(xored, &subkeys);
        out.extend_from_slice(&ct);
        prev = ct;
    }
    out
}

/// Decrypts `ciphertext` using FIPS 46-3 DES-CBC WITHOUT stripping padding.
///
/// SNMPv3 devices may zero-pad or PKCS#7-pad the ScopedPDU (RFC 3414 §8.1.1.2); because the
/// inner BER SEQUENCE is self-delimiting, leaving trailing padding bytes intact works with
/// every compliant agent.
pub(crate) fn des_cbc_decrypt_raw(
    key: [u8; 8],
    iv: [u8; 8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(DES_BLOCK_SIZE) {
        return Err(SnmpError::MalformedBer(format!(
            "DES-CBC ciphertext length {} is not a non-zero multiple of {DES_BLOCK_SIZE}",
            ciphertext.len()
        )));
    }
    let mut subkeys = key_schedule(key);
    subkeys.reverse();

    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = iv;
    let (blocks, _) = ciphertext.as_chunks::<DES_BLOCK_SIZE>();
    for &ct in blocks {
        let dec = des_crypt_block(ct, &subkeys);
        for i in 0..DES_BLOCK_SIZE {
            out.push(dec[i] ^ prev[i]);
        }
        prev = ct;
    }
    Ok(out)
}

fn split_snmp_des_key(key: &[u8], salt: &[u8]) -> Result<([u8; 8], [u8; 8]), SnmpError> {
    if key.len() < SNMP_DES_KEY_LEN {
        return Err(SnmpError::MalformedBer(format!(
            "DES privacy key must be at least {SNMP_DES_KEY_LEN} bytes, got {}",
            key.len()
        )));
    }
    if salt.len() != DES_BLOCK_SIZE {
        return Err(SnmpError::MalformedBer(format!(
            "DES privParameters must be {DES_BLOCK_SIZE} bytes, got {}",
            salt.len()
        )));
    }
    let mut des_key = [0u8; DES_BLOCK_SIZE];
    des_key.copy_from_slice(&key[0..8]);
    let mut iv = [0u8; DES_BLOCK_SIZE];
    for i in 0..DES_BLOCK_SIZE {
        iv[i] = key[8 + i] ^ salt[i];
    }
    Ok((des_key, iv))
}

/// Encrypts an SNMPv3 ScopedPDU using RFC 3414 §8.1.1.1 CBC-DES (`key[0..8]` = DES key,
/// `key[8..16]` = `preIv`, `iv = preIv XOR salt`).
pub(crate) fn snmp_des_cbc_encrypt(
    key: &[u8],
    salt: &[u8; 8],
    plaintext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    let (des_key, iv) = split_snmp_des_key(key, salt)?;
    Ok(des_cbc_encrypt(des_key, iv, plaintext))
}

/// Decrypts an SNMPv3 ScopedPDU using RFC 3414 §8.1.1.1 CBC-DES without stripping padding.
pub(crate) fn snmp_des_cbc_decrypt(
    key: &[u8],
    salt: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    let (des_key, iv) = split_snmp_des_key(key, salt)?;
    des_cbc_decrypt_raw(des_key, iv, ciphertext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips_46_3_des_ecb_known_answer_vectors() {
        // Classic FIPS 46-3 / Schneier / Grabbe vector.
        let key1 = [0x13, 0x34, 0x57, 0x79, 0x9b, 0xbc, 0xdf, 0xf1];
        let pt1 = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let ct1 = [0x85, 0xe8, 0x13, 0x54, 0x0f, 0x0a, 0xb4, 0x05];
        assert_eq!(des_encrypt_block(key1, pt1), ct1);
        assert_eq!(des_decrypt_block(key1, ct1), pt1);

        // FIPS 81 Appendix B ECB vector ("Now is t").
        let key2 = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let pt2 = *b"Now is t";
        let ct2 = [0x3f, 0xa4, 0x0e, 0x8a, 0x98, 0x4d, 0x48, 0x15];
        assert_eq!(des_encrypt_block(key2, pt2), ct2);
        assert_eq!(des_decrypt_block(key2, ct2), pt2);

        // NBS Special Publication 500-20 known-answer vectors.
        let key3 = [0x00; 8];
        let pt3 = [0x00; 8];
        let ct3 = [0x8c, 0xa6, 0x4d, 0xe9, 0xc1, 0xb1, 0x23, 0xa7];
        assert_eq!(des_encrypt_block(key3, pt3), ct3);
        assert_eq!(des_decrypt_block(key3, ct3), pt3);

        let key4 = [0x0e, 0x32, 0x92, 0x32, 0xea, 0x6d, 0x0d, 0x73];
        let pt4 = [0x87; 8];
        let ct4 = [0x00; 8];
        assert_eq!(des_encrypt_block(key4, pt4), ct4);
        assert_eq!(des_decrypt_block(key4, ct4), pt4);
    }

    #[test]
    fn fips_81_des_cbc_known_answer_vector() -> Result<(), SnmpError> {
        // FIPS 81 Appendix B CBC vector:
        // Key = 0123456789ABCDEF, IV = 1234567890ABCDEF
        // Plaintext = "Now is the time for all " (24 bytes = 3 exact blocks)
        let key = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let iv = [0x12, 0x34, 0x56, 0x78, 0x90, 0xab, 0xcd, 0xef];
        let pt = b"Now is the time for all ";
        let expected_first_24 = [
            0xe5, 0xc7, 0xcd, 0xde, 0x87, 0x2b, 0xf2, 0x7c, 0x43, 0xe9, 0x34, 0x00, 0x8c, 0x38,
            0x9c, 0x0f, 0x68, 0x37, 0x88, 0x49, 0x9a, 0x7c, 0x05, 0xf6,
        ];

        let encrypted = des_cbc_encrypt(key, iv, pt);
        // First 24 bytes are the exact 3 CBC blocks; trailing 8 bytes are the PKCS#7 padding block.
        assert_eq!(&encrypted[..24], &expected_first_24);
        assert_eq!(encrypted.len(), 32);

        // Decrypting raw 24-byte ciphertext (no PKCS#7 block, e.g. zero-padded SNMP agent) works!
        let dec_raw = des_cbc_decrypt_raw(key, iv, &expected_first_24)?;
        assert_eq!(dec_raw.as_slice(), pt);

        // Decrypting PKCS#7-padded ciphertext preserves plaintext prefix + padding bytes.
        let dec_padded = des_cbc_decrypt_raw(key, iv, &encrypted)?;
        assert_eq!(&dec_padded[..pt.len()], pt);
        assert_eq!(&dec_padded[pt.len()..], &[8u8; 8]);
        Ok(())
    }

    #[test]
    fn snmp_des_cbc_preserves_zero_and_pkcs7_padded_scoped_pdus() -> Result<(), SnmpError> {
        let mut localized_key = [0u8; 16];
        localized_key[0..8].copy_from_slice(&[0x13, 0x34, 0x57, 0x79, 0x9b, 0xbc, 0xdf, 0xf1]);
        localized_key[8..16].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44]);
        let salt = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let payload = b"\x30\x05\x04\x01A\x05\x00"; // 7-byte BER SEQUENCE

        // Encrypt via snmp_des_cbc_encrypt (PKCS#7 padded) and decrypt.
        let ct = snmp_des_cbc_encrypt(&localized_key, &salt, payload)?;
        assert_eq!(ct.len(), 8);
        let dec = snmp_des_cbc_decrypt(&localized_key, &salt, &ct)?;
        assert_eq!(&dec[..payload.len()], payload);

        // Simulate a zero-padding SNMP agent (RFC 3414 §8.1.1.2).
        let (des_key, iv) = split_snmp_des_key(&localized_key, &salt)?;
        let mut zero_padded = payload.to_vec();
        zero_padded.push(0x00);
        let mut xored = [0u8; 8];
        for i in 0..8 {
            xored[i] = zero_padded[i] ^ iv[i];
        }
        let agent_ct = des_encrypt_block(des_key, xored);
        let agent_dec = snmp_des_cbc_decrypt(&localized_key, &salt, &agent_ct)?;
        assert_eq!(&agent_dec[..payload.len()], payload);
        assert_eq!(agent_dec[7], 0x00);

        // Reject invalid key / salt / unaligned ciphertext lengths.
        assert!(snmp_des_cbc_encrypt(&[0u8; 8], &salt, payload).is_err());
        assert!(snmp_des_cbc_decrypt(&localized_key, &[0u8; 4], &ct).is_err());
        assert!(snmp_des_cbc_decrypt(&localized_key, &salt, &[0u8; 7]).is_err());
        assert!(snmp_des_cbc_decrypt(&localized_key, &salt, &[]).is_err());
        Ok(())
    }
}
