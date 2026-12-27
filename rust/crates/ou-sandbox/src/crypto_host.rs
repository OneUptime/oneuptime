//! Host cryptographic helpers (`crypto.*`) and RFC 6238 TOTP generation
//! (`oneuptime.getTotpCode`) exposed into the sandbox.
//!
//! Supports SHA-256, SHA-384, SHA-512, SHA-224, SHA-512/256, SHA-512/224,
//! SHA-1, MD5, SHA3-256, SHA3-384, SHA3-512, and RIPEMD-160 (both hash and
//! HMAC, `#14459` Finding 4).

use crate::error::SandboxError;
#[cfg(any(test, feature = "testkit"))]
use chrono::Utc;
#[cfg(any(test, feature = "testkit"))]
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use md5::Md5;
use rand::{Rng, RngCore};
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512, Sha512_224, Sha512_256};
use std::fmt::Debug;
use uuid::Uuid;

/// Hard cap on a single `crypto.randomBytes(size)` request (`1,000,000`,
/// `VMRunner`'s `MAX_SANDBOX_RANDOM_BYTES`).
pub const MAX_RANDOM_BYTES: usize = 1_000_000;

/// Longest data or key a hash or HMAC takes, in UTF-16 code units
/// (`10 MiB`, `VMRunner`'s `MAX_SANDBOX_CRYPTO_INPUT_CHARS`).
pub const MAX_CRYPTO_INPUT_CHARS: usize = 10 * 1024 * 1024;

/// Maximum span supported by `crypto.randomInt(min, max)` (`2^48 - 1`, matching Node.js).
pub const MAX_RANDOM_INT_RANGE: u64 = (1u64 << 48) - 1;

/// Supported hash and HMAC algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgorithm {
    /// SHA-224.
    Sha224,
    /// SHA-256.
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
    /// SHA-512/224.
    Sha512_224,
    /// SHA-512/256.
    Sha512_256,
    /// SHA-1.
    Sha1,
    /// MD5.
    Md5,
    /// SHA3-256 (FIPS 202).
    Sha3_256,
    /// SHA3-384 (FIPS 202).
    Sha3_384,
    /// SHA3-512 (FIPS 202).
    Sha3_512,
    /// RIPEMD-160.
    Ripemd160,
}

impl HashAlgorithm {
    /// Parses an algorithm by a name Node's crypto (OpenSSL) knows it by, in
    /// any case: `"sha256"`, `"SHA-256"`, `"sha2-256"`, `"RSA-SHA256"`,
    /// `"sha256WithRSAEncryption"`, `"sha224"`, `"sha512-256"`, `"sha3-256"`,
    /// `"ripemd160"`, `"md5"`, ... (not `"sha_256"`).
    pub fn parse(name: &str) -> Result<Self, SandboxError> {
        match name.to_ascii_lowercase().as_str() {
            "sha224" | "sha-224" | "sha2-224" | "rsa-sha224" | "sha224withrsaencryption" => {
                Ok(Self::Sha224)
            }
            "sha256" | "sha-256" | "sha2-256" | "rsa-sha256" | "sha256withrsaencryption" => {
                Ok(Self::Sha256)
            }
            "sha384" | "sha-384" | "sha2-384" | "rsa-sha384" | "sha384withrsaencryption" => {
                Ok(Self::Sha384)
            }
            "sha512" | "sha-512" | "sha2-512" | "rsa-sha512" | "sha512withrsaencryption" => {
                Ok(Self::Sha512)
            }
            "sha512-224" | "sha-512-224" | "sha512/224" | "rsa-sha512/224" => Ok(Self::Sha512_224),
            "sha512-256" | "sha-512-256" | "sha512/256" | "rsa-sha512/256" => Ok(Self::Sha512_256),
            "sha1" | "sha-1" | "rsa-sha1" | "ssl3-sha1" | "sha1withrsaencryption" => Ok(Self::Sha1),
            "md5" | "rsa-md5" | "ssl3-md5" | "md5withrsaencryption" => Ok(Self::Md5),
            "sha3-256" | "sha3256" => Ok(Self::Sha3_256),
            "sha3-384" | "sha3384" => Ok(Self::Sha3_384),
            "sha3-512" | "sha3512" => Ok(Self::Sha3_512),
            "ripemd160" | "ripemd-160" | "rmd160" | "rsa-ripemd160" => Ok(Self::Ripemd160),
            _ => Err(SandboxError::RuntimeError(format!(
                "Unsupported crypto algorithm: {name}"
            ))),
        }
    }
}

/// Pure-Rust streaming Keccak/SHA-3 sponge (FIPS 202: SHA3-256, SHA3-384, SHA3-512).
#[derive(Debug, Clone)]
pub struct Sha3State {
    state: [u64; 25],
    rate_bytes: usize,
    out_bytes: usize,
    buf: [u8; 136],
    buf_len: usize,
}

impl Sha3State {
    fn new(rate_bytes: usize, out_bytes: usize) -> Self {
        Self {
            state: [0u64; 25],
            rate_bytes,
            out_bytes,
            buf: [0u8; 136],
            buf_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = (self.rate_bytes - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == self.rate_bytes {
                self.absorb_block();
                self.buf_len = 0;
            }
        }
    }

    fn absorb_block(&mut self) {
        let lanes = self.rate_bytes / 8;
        for i in 0..lanes {
            let chunk = &self.buf[i * 8..i * 8 + 8];
            let lane = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            self.state[i] ^= lane;
        }
        keccak_f1600(&mut self.state);
    }

    fn finish(mut self) -> Vec<u8> {
        // SHA-3 domain separator 0x06 + pad10*1
        self.buf[self.buf_len] = 0x06;
        for b in &mut self.buf[self.buf_len + 1..self.rate_bytes] {
            *b = 0;
        }
        self.buf[self.rate_bytes - 1] |= 0x80;
        self.absorb_block();

        let mut out = Vec::with_capacity(self.out_bytes);
        let mut idx = 0usize;
        while out.len() < self.out_bytes {
            let lane_bytes = self.state[idx].to_le_bytes();
            let take = (self.out_bytes - out.len()).min(8);
            out.extend_from_slice(&lane_bytes[..take]);
            idx += 1;
        }
        out
    }
}

fn keccak_f1600(a: &mut [u64; 25]) {
    const RC: [u64; 24] = [
        0x0000_0000_0000_0001,
        0x0000_0000_0000_8082,
        0x8000_0000_0000_808a,
        0x8000_0000_8000_8000,
        0x0000_0000_0000_808b,
        0x0000_0000_8000_0001,
        0x8000_0000_8000_8081,
        0x8000_0000_0000_8009,
        0x0000_0000_0000_008a,
        0x0000_0000_0000_0088,
        0x0000_0000_8000_8009,
        0x0000_0000_8000_000a,
        0x0000_0000_8000_808b,
        0x8000_0000_0000_008b,
        0x8000_0000_0000_8089,
        0x8000_0000_0000_8003,
        0x8000_0000_0000_8002,
        0x8000_0000_0000_0080,
        0x0000_0000_0000_800a,
        0x8000_0000_8000_000a,
        0x8000_0000_8000_8081,
        0x8000_0000_0000_8080,
        0x0000_0000_8000_0001,
        0x8000_0000_8000_8008,
    ];
    const RHO: [u32; 25] = [
        0, 1, 62, 28, 27, 36, 44, 6, 55, 20, 3, 10, 43, 25, 39, 41, 45, 15, 21, 8, 18, 2, 61, 56,
        14,
    ];
    const PI: [usize; 25] = [
        0, 10, 20, 5, 15, 16, 1, 11, 21, 6, 7, 17, 2, 12, 22, 23, 8, 18, 3, 13, 14, 24, 9, 19, 4,
    ];

    for &rc in &RC {
        let mut c = [0u64; 5];
        for x in 0..5 {
            c[x] = a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20];
        }
        let mut d = [0u64; 5];
        for x in 0..5 {
            d[x] = c[(x + 4) % 5] ^ c[(x + 1) % 5].rotate_left(1);
        }
        for i in 0..25 {
            a[i] ^= d[i % 5];
        }
        let mut b = [0u64; 25];
        for i in 0..25 {
            b[PI[i]] = a[i].rotate_left(RHO[i]);
        }
        for y in (0..25).step_by(5) {
            for x in 0..5 {
                a[y + x] = b[y + x] ^ ((!b[y + (x + 1) % 5]) & b[y + (x + 2) % 5]);
            }
        }
        a[0] ^= rc;
    }
}

/// Pure-Rust streaming RIPEMD-160.
#[derive(Debug, Clone)]
pub struct Ripemd160State {
    h: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Ripemd160State {
    fn new() -> Self {
        Self {
            h: [
                0x6745_2301,
                0xefcd_ab89,
                0x98ba_dcfe,
                0x1032_5476,
                0xc3d2_e1f0,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const RL: [usize; 80] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 7, 4, 13, 1, 10, 6, 15, 3, 12, 0,
            9, 5, 2, 14, 11, 8, 3, 10, 14, 4, 9, 15, 8, 1, 2, 7, 0, 6, 13, 11, 5, 12, 1, 9, 11, 10,
            0, 8, 12, 4, 13, 3, 7, 15, 14, 5, 6, 2, 4, 0, 5, 9, 7, 12, 2, 10, 14, 1, 3, 8, 11, 6,
            15, 13,
        ];
        const RR: [usize; 80] = [
            5, 14, 7, 0, 9, 2, 11, 4, 13, 6, 15, 8, 1, 10, 3, 12, 6, 11, 3, 7, 0, 13, 5, 10, 14,
            15, 8, 12, 4, 9, 1, 2, 15, 5, 1, 3, 7, 14, 6, 9, 11, 8, 12, 2, 10, 0, 4, 13, 8, 6, 4,
            1, 3, 11, 15, 0, 5, 12, 2, 13, 9, 7, 10, 14, 12, 15, 10, 4, 1, 5, 8, 7, 6, 2, 13, 14,
            0, 3, 9, 11,
        ];
        const SL: [u32; 80] = [
            11, 14, 15, 12, 5, 8, 7, 9, 11, 13, 14, 15, 6, 7, 9, 8, 7, 6, 8, 13, 11, 9, 7, 15, 7,
            12, 15, 9, 11, 7, 13, 12, 11, 13, 6, 7, 14, 9, 13, 15, 14, 8, 13, 6, 5, 12, 7, 5, 11,
            12, 14, 15, 14, 15, 9, 8, 9, 14, 5, 6, 8, 6, 5, 12, 9, 15, 5, 11, 6, 8, 13, 12, 5, 12,
            13, 14, 11, 8, 5, 6,
        ];
        const SR: [u32; 80] = [
            8, 9, 9, 11, 13, 15, 15, 5, 7, 7, 8, 11, 14, 14, 12, 6, 9, 13, 15, 7, 12, 8, 9, 11, 7,
            7, 12, 7, 6, 15, 13, 11, 9, 7, 15, 11, 8, 6, 6, 14, 12, 13, 5, 14, 13, 13, 7, 5, 15, 5,
            8, 11, 14, 14, 6, 14, 6, 9, 12, 9, 12, 5, 15, 8, 8, 5, 12, 9, 12, 5, 14, 6, 8, 13, 6,
            5, 15, 13, 11, 11,
        ];

        let mut x = [0u32; 16];
        for i in 0..16 {
            x[i] = u32::from_le_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }

        let (mut al, mut bl, mut cl, mut dl, mut el) =
            (self.h[0], self.h[1], self.h[2], self.h[3], self.h[4]);
        let (mut ar, mut br, mut cr, mut dr, mut er) =
            (self.h[0], self.h[1], self.h[2], self.h[3], self.h[4]);

        for j in 0..80 {
            let (fl, kl) = match j {
                0..=15 => (bl ^ cl ^ dl, 0x0000_0000u32),
                16..=31 => ((bl & cl) | (!bl & dl), 0x5a82_7999),
                32..=47 => ((bl | !cl) ^ dl, 0x6ed9_eba1),
                48..=63 => ((bl & dl) | (cl & !dl), 0x8f1b_bcdc),
                _ => (bl ^ (cl | !dl), 0xa953_fd4e),
            };
            let t = al
                .wrapping_add(fl)
                .wrapping_add(x[RL[j]])
                .wrapping_add(kl)
                .rotate_left(SL[j])
                .wrapping_add(el);
            al = el;
            el = dl;
            dl = cl.rotate_left(10);
            cl = bl;
            bl = t;

            let (fr, kr) = match j {
                0..=15 => (br ^ (cr | !dr), 0x50a2_8be6u32),
                16..=31 => ((br & dr) | (cr & !dr), 0x5c4d_d124),
                32..=47 => ((br | !cr) ^ dr, 0x6d70_3ef3),
                48..=63 => ((br & cr) | (!br & dr), 0x7a6d_76e9),
                _ => (br ^ cr ^ dr, 0x0000_0000),
            };
            let t = ar
                .wrapping_add(fr)
                .wrapping_add(x[RR[j]])
                .wrapping_add(kr)
                .rotate_left(SR[j])
                .wrapping_add(er);
            ar = er;
            er = dr;
            dr = cr.rotate_left(10);
            cr = br;
            br = t;
        }

        let t = self.h[1].wrapping_add(cl).wrapping_add(dr);
        self.h[1] = self.h[2].wrapping_add(dl).wrapping_add(er);
        self.h[2] = self.h[3].wrapping_add(el).wrapping_add(ar);
        self.h[3] = self.h[4].wrapping_add(al).wrapping_add(br);
        self.h[4] = self.h[0].wrapping_add(bl).wrapping_add(cr);
        self.h[0] = t;
    }

    fn finish(mut self) -> Vec<u8> {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_len = if self.buf_len <= 56 {
            56 - self.buf_len
        } else {
            120 - self.buf_len
        };
        self.update(&vec![0u8; pad_len]);
        self.update(&bit_len.to_le_bytes());

        let mut out = Vec::with_capacity(20);
        for word in self.h {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out
    }
}

/// Generic RFC 2104 HMAC wrapper for our pure-Rust hashes (SHA-3 & RIPEMD-160).
#[derive(Debug, Clone)]
pub struct GenericHmac {
    algorithm: HashAlgorithm,
    block_size: usize,
    opad_key: Vec<u8>,
    inner: Box<Hasher>,
}

impl GenericHmac {
    fn new(algorithm: HashAlgorithm, block_size: usize, key: &[u8]) -> Self {
        let key_block = if key.len() > block_size {
            compute_hash_bytes(algorithm, key)
        } else {
            key.to_vec()
        };
        let mut ipad = vec![0x36u8; block_size];
        let mut opad = vec![0x5cu8; block_size];
        for (i, &b) in key_block.iter().enumerate() {
            ipad[i] ^= b;
            opad[i] ^= b;
        }
        let mut inner = Hasher::hash(algorithm);
        inner.update(&ipad);
        Self {
            algorithm,
            block_size,
            opad_key: opad,
            inner: Box::new(inner),
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    fn finish(self) -> Vec<u8> {
        let _ = self.block_size;
        let inner_digest = self.inner.finish();
        let mut outer = Hasher::hash(self.algorithm);
        outer.update(&self.opad_key);
        outer.update(&inner_digest);
        outer.finish()
    }
}

/// A hash or HMAC in progress: every chunk goes in as it comes, so a run
/// that hashes in parts holds none of them, and the digest is the one the
/// chunks make one after another.
#[derive(Clone)]
pub enum Hasher {
    /// A hash.
    Sha224(Sha224),
    /// A hash.
    Sha256(Sha256),
    /// A hash.
    Sha384(Sha384),
    /// A hash.
    Sha512(Sha512),
    /// A hash.
    Sha512_224(Sha512_224),
    /// A hash.
    Sha512_256(Sha512_256),
    /// A hash.
    Sha1(Sha1),
    /// A hash.
    Md5(Md5),
    /// A hash.
    Sha3(Sha3State),
    /// A hash.
    Ripemd160(Ripemd160State),
    /// An HMAC.
    HmacSha224(Hmac<Sha224>),
    /// An HMAC.
    HmacSha256(Hmac<Sha256>),
    /// An HMAC.
    HmacSha384(Hmac<Sha384>),
    /// An HMAC.
    HmacSha512(Hmac<Sha512>),
    /// An HMAC.
    HmacSha512_224(Hmac<Sha512_224>),
    /// An HMAC.
    HmacSha512_256(Hmac<Sha512_256>),
    /// An HMAC.
    HmacSha1(Hmac<Sha1>),
    /// An HMAC.
    HmacMd5(Hmac<Md5>),
    /// An HMAC over SHA-3 / RIPEMD-160.
    HmacGeneric(GenericHmac),
}

impl Debug for Hasher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hasher")
    }
}

impl Hasher {
    /// A hash of nothing yet.
    pub fn hash(algorithm: HashAlgorithm) -> Self {
        match algorithm {
            HashAlgorithm::Sha224 => Self::Sha224(Sha224::new()),
            HashAlgorithm::Sha256 => Self::Sha256(Sha256::new()),
            HashAlgorithm::Sha384 => Self::Sha384(Sha384::new()),
            HashAlgorithm::Sha512 => Self::Sha512(Sha512::new()),
            HashAlgorithm::Sha512_224 => Self::Sha512_224(Sha512_224::new()),
            HashAlgorithm::Sha512_256 => Self::Sha512_256(Sha512_256::new()),
            HashAlgorithm::Sha1 => Self::Sha1(Sha1::new()),
            HashAlgorithm::Md5 => Self::Md5(Md5::new()),
            HashAlgorithm::Sha3_256 => Self::Sha3(Sha3State::new(136, 32)),
            HashAlgorithm::Sha3_384 => Self::Sha3(Sha3State::new(104, 48)),
            HashAlgorithm::Sha3_512 => Self::Sha3(Sha3State::new(72, 64)),
            HashAlgorithm::Ripemd160 => Self::Ripemd160(Ripemd160State::new()),
        }
    }

    /// An HMAC of nothing yet, keyed with `key`.
    pub fn hmac(algorithm: HashAlgorithm, key: &[u8]) -> Result<Self, SandboxError> {
        Ok(match algorithm {
            HashAlgorithm::Sha224 => {
                Self::HmacSha224(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha256 => {
                Self::HmacSha256(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha384 => {
                Self::HmacSha384(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha512 => {
                Self::HmacSha512(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha512_224 => {
                Self::HmacSha512_224(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha512_256 => {
                Self::HmacSha512_256(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha1 => {
                Self::HmacSha1(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Md5 => {
                Self::HmacMd5(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha3_256 => Self::HmacGeneric(GenericHmac::new(algorithm, 136, key)),
            HashAlgorithm::Sha3_384 => Self::HmacGeneric(GenericHmac::new(algorithm, 104, key)),
            HashAlgorithm::Sha3_512 => Self::HmacGeneric(GenericHmac::new(algorithm, 72, key)),
            HashAlgorithm::Ripemd160 => Self::HmacGeneric(GenericHmac::new(algorithm, 64, key)),
        })
    }

    /// Takes the next chunk.
    pub fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha224(hash) => Digest::update(hash, data),
            Self::Sha256(hash) => Digest::update(hash, data),
            Self::Sha384(hash) => Digest::update(hash, data),
            Self::Sha512(hash) => Digest::update(hash, data),
            Self::Sha512_224(hash) => Digest::update(hash, data),
            Self::Sha512_256(hash) => Digest::update(hash, data),
            Self::Sha1(hash) => Digest::update(hash, data),
            Self::Md5(hash) => Digest::update(hash, data),
            Self::Sha3(hash) => hash.update(data),
            Self::Ripemd160(hash) => hash.update(data),
            Self::HmacSha224(mac) => Mac::update(mac, data),
            Self::HmacSha256(mac) => Mac::update(mac, data),
            Self::HmacSha384(mac) => Mac::update(mac, data),
            Self::HmacSha512(mac) => Mac::update(mac, data),
            Self::HmacSha512_224(mac) => Mac::update(mac, data),
            Self::HmacSha512_256(mac) => Mac::update(mac, data),
            Self::HmacSha1(mac) => Mac::update(mac, data),
            Self::HmacMd5(mac) => Mac::update(mac, data),
            Self::HmacGeneric(mac) => mac.update(data),
        }
    }

    /// The digest of every chunk taken.
    pub fn finish(self) -> Vec<u8> {
        match self {
            Self::Sha224(hash) => hash.finalize().to_vec(),
            Self::Sha256(hash) => hash.finalize().to_vec(),
            Self::Sha384(hash) => hash.finalize().to_vec(),
            Self::Sha512(hash) => hash.finalize().to_vec(),
            Self::Sha512_224(hash) => hash.finalize().to_vec(),
            Self::Sha512_256(hash) => hash.finalize().to_vec(),
            Self::Sha1(hash) => hash.finalize().to_vec(),
            Self::Md5(hash) => hash.finalize().to_vec(),
            Self::Sha3(hash) => hash.finish(),
            Self::Ripemd160(hash) => hash.finish(),
            Self::HmacSha224(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha256(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha384(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha512(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha512_224(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha512_256(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha1(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacMd5(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacGeneric(mac) => mac.finish(),
        }
    }
}

/// Computes a raw digest of `data` using `algorithm`.
pub fn compute_hash_bytes(algorithm: HashAlgorithm, data: &[u8]) -> Vec<u8> {
    let mut hasher = Hasher::hash(algorithm);
    hasher.update(data);
    hasher.finish()
}

/// The error for a key HMAC refuses. HMAC takes keys of any length, so the
/// `hmac` crate never does; its API can, though.
fn hmac_key_refused(error: hmac::digest::InvalidLength) -> SandboxError {
    SandboxError::RuntimeError(format!("HMAC initialization failed: {error}"))
}

/// Computes raw HMAC bytes for `algorithm`, `key`, and `data`.
pub fn compute_hmac_bytes(
    algorithm: HashAlgorithm,
    key: &[u8],
    data: &[u8],
) -> Result<Vec<u8>, SandboxError> {
    let mut hasher = Hasher::hmac(algorithm, key)?;
    hasher.update(data);
    Ok(hasher.finish())
}

/// Generates `size` CSPRNG bytes, enforcing `size <= MAX_RANDOM_BYTES`.
pub fn random_bytes(size: usize) -> Result<Vec<u8>, SandboxError> {
    if size > MAX_RANDOM_BYTES {
        return Err(random_bytes_size_error());
    }
    let mut buf = vec![0u8; size];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    Ok(buf)
}

/// What `crypto.randomBytes(size)` fails with unless `size` is an integer
/// from 0 to `MAX_RANDOM_BYTES` (`VMRunner`'s message).
pub fn random_bytes_size_error() -> SandboxError {
    SandboxError::RuntimeError(format!(
        "crypto.randomBytes size must be an integer between 0 and {MAX_RANDOM_BYTES}."
    ))
}

/// Generates a random RFC 4122 UUIDv4 string.
pub fn random_uuid() -> String {
    Uuid::new_v4().to_string()
}

/// An integer as Node's ERR_OUT_OF_RANGE quotes the value it received:
/// beyond 2^32 either way, with `_` between groups of three digits.
fn node_received(value: i128) -> String {
    let digits = value.unsigned_abs().to_string();
    if value.unsigned_abs() <= 1 << 32 {
        return value.to_string();
    }
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push('_');
        }
        grouped.push(digit);
    }
    if value < 0 {
        grouped.insert(0, '-');
    }
    grouped
}

/// Generates a cryptographically strong uniform integer in `[min, max)`.
pub fn random_int(min: i64, max: i64) -> Result<i64, SandboxError> {
    // Node's messages (ERR_OUT_OF_RANGE). VMRunner always passes both bounds,
    // so the range is always called "max - min".
    if min >= max {
        return Err(SandboxError::RuntimeError(format!(
            "RangeError: The value of \"max\" is out of range. It must be greater than the value of \"min\" ({min}). Received {}",
            node_received(i128::from(max))
        )));
    }
    let span = max.abs_diff(min);
    if span > MAX_RANDOM_INT_RANGE {
        return Err(SandboxError::RuntimeError(format!(
            "RangeError: The value of \"max - min\" is out of range. It must be <= {MAX_RANDOM_INT_RANGE}. Received {}",
            node_received(i128::from(span))
        )));
    }
    // Uniform over the range, from the operating system's generator.
    Ok(rand::rngs::OsRng.gen_range(min..max))
}

/// Generates an RFC 6238 TOTP code (HMAC-SHA1) from a Base32-encoded secret.
#[cfg(any(test, feature = "testkit"))]
pub fn generate_totp_code(
    secret_base32: &str,
    unix_secs: u64,
    period_secs: u64,
    digits: u32,
) -> Result<String, SandboxError> {
    if period_secs == 0 {
        return Err(SandboxError::RuntimeError(
            "TOTP period must be greater than zero".to_string(),
        ));
    }
    if !(6..=8).contains(&digits) {
        return Err(SandboxError::RuntimeError(
            "TOTP digits must be between 6 and 8".to_string(),
        ));
    }

    let cleaned: String = secret_base32
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        return Err(SandboxError::RuntimeError(
            "TOTP secret cannot be empty".to_string(),
        ));
    }

    let key = BASE32_NOPAD
        .decode(cleaned.as_bytes())
        .map_err(|e| SandboxError::RuntimeError(format!("Invalid Base32 TOTP secret: {e}")))?;

    let counter = unix_secs / period_secs;
    let counter_bytes = counter.to_be_bytes();
    // An HMAC-SHA1 digest is 20 bytes, and the offset at most 15: the
    // indexing below stays in range.
    let digest = compute_hmac_bytes(HashAlgorithm::Sha1, &key, &counter_bytes)?;
    let offset = usize::from(digest[19] & 0x0f);
    let slice = &digest[offset..offset + 4];
    let binary = (u32::from(slice[0] & 0x7f) << 24)
        | (u32::from(slice[1]) << 16)
        | (u32::from(slice[2]) << 8)
        | u32::from(slice[3]);
    let modulo = 10u32.pow(digits);
    let otp = binary % modulo;
    Ok(format!("{otp:0width$}", width = digits as usize))
}

/// Provider interface for `oneuptime.getTotpCode(secretOrName)`.
pub trait TotpProvider: Send + Sync + Debug {
    /// Generates or fetches a TOTP code for the given secret or secret name.
    fn get_code(&self, secret_or_name: &str) -> Result<String, SandboxError>;
}

/// Default RFC 6238 TOTP provider interpreting the argument directly as a Base32 secret
/// (30-second period, 6 digits, current UTC wall-clock time).
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultTotpProvider;

#[cfg(any(test, feature = "testkit"))]
impl TotpProvider for DefaultTotpProvider {
    fn get_code(&self, secret_or_name: &str) -> Result<String, SandboxError> {
        let now_secs = u64::try_from(Utc::now().timestamp().max(0)).unwrap_or(0);
        generate_totp_code(secret_or_name, now_secs, 30, 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hasher_is_debugged_without_its_state() -> Result<(), SandboxError> {
        // An HMAC's state is derived from its key: none of it is printed.
        assert_eq!(
            format!("{:?}", Hasher::hash(HashAlgorithm::Sha256)),
            "Hasher"
        );
        assert_eq!(
            format!("{:?}", Hasher::hmac(HashAlgorithm::Sha256, b"secret")?),
            "Hasher"
        );
        Ok(())
    }

    #[test]
    fn a_refused_hmac_key_is_reported_as_a_runtime_error() {
        assert_eq!(
            hmac_key_refused(hmac::digest::InvalidLength),
            SandboxError::RuntimeError("HMAC initialization failed: Invalid Length".to_string())
        );
    }

    #[test]
    fn sha3_ripemd160_sha224_and_sha512_256_match_standard_vectors() {
        assert_eq!(
            hex::encode(compute_hash_bytes(HashAlgorithm::Sha3_256, b"")),
            "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a"
        );
        assert_eq!(
            hex::encode(compute_hash_bytes(HashAlgorithm::Sha3_256, b"abc")),
            "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"
        );
        assert_eq!(
            hex::encode(compute_hash_bytes(HashAlgorithm::Ripemd160, b"abc")),
            "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"
        );
        assert_eq!(
            hex::encode(compute_hash_bytes(HashAlgorithm::Sha224, b"abc")),
            "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"
        );
        assert_eq!(
            hex::encode(compute_hash_bytes(HashAlgorithm::Sha512_256, b"abc")),
            "53048e2681941ef99b2e29b76b4c7dabe4c2d0c634fc6d46e0e2f13107e7af23"
        );
    }
}
