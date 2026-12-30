//! Deterministic SHA-256 counter-mode PRNG and fixture generators for `ClosedLoopBenchmark`
//! (Node's `ClosedLoopScenarios.ts` lines 107-495, Issue #13222 / #16116).

use sha2::{Digest, Sha256};

/// Default benchmark seed matching Node (`DEFAULT_CLOSED_LOOP_SEED`).
pub const DEFAULT_CLOSED_LOOP_SEED: u64 = 20_261_207;

/// Default benchmark wall-clock timestamp matching Node (`DEFAULT_CLOSED_LOOP_NOW_ISO`).
pub const DEFAULT_CLOSED_LOOP_NOW_ISO: &str = "2026-06-15T12:00:00.000Z";

const UINT32_MODULUS: f64 = 4_294_967_296.0;

/// Cryptographic SHA-256 counter-mode deterministic stream.
///
/// Produces identical draws across platforms and Rust/Node versions without relying on
/// unseeded randomness or LCG arithmetic (`createDeterministicRandom`).
#[derive(Debug, Clone)]
pub struct DeterministicRandom {
    seed: u64,
    counter: u64,
}

impl DeterministicRandom {
    /// Creates a new deterministic stream from an explicit `seed`.
    pub fn new(seed: u64) -> Self {
        Self { seed, counter: 0 }
    }

    /// Returns the next uniform float in `[0.0, 1.0)`.
    pub fn next_fraction(&mut self) -> f64 {
        let mut hasher = Sha256::new();
        hasher.update(format!("oneuptime-closed-loop:{}:{}", self.seed, self.counter).as_bytes());
        self.counter = self.counter.saturating_add(1);
        let digest = hasher.finalize();
        let value32 = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
        f64::from(value32) / UINT32_MODULUS
    }

    /// Returns the next deterministic integer in `[0, limit)`.
    pub fn next_below(&mut self, limit: u64) -> u64 {
        if limit <= 1 {
            let _ = self.next_fraction();
            return 0;
        }
        let frac = self.next_fraction();
        let value = (frac * (limit as f64)).floor();
        (value as u64).min(limit - 1)
    }

    /// Deterministic lowercase hexadecimal string of `length` nibbles.
    pub fn hex(&mut self, length: usize) -> String {
        const ALPHABET: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(length);
        for _ in 0..length {
            let idx = self.next_below(16) as usize;
            out.push(char::from(ALPHABET[idx]));
        }
        out
    }

    /// Deterministic RFC 4122 version 4 UUID string.
    pub fn uuid(&mut self) -> String {
        let mut bytes = [0u8; 16];
        for slot in &mut bytes {
            *slot = self.next_below(256) as u8;
        }
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let encoded = hex::encode(bytes);
        format!(
            "{}-{}-{}-{}-{}",
            &encoded[0..8],
            &encoded[8..12],
            &encoded[12..16],
            &encoded[16..20],
            &encoded[20..32]
        )
    }

    /// Deterministic 40-char lowercase Git commit SHA.
    pub fn commit_sha(&mut self) -> String {
        self.hex(40)
    }

    /// Builds a deterministic synthetic token dynamically so source files contain zero static
    /// credential-shaped literals while still exercising real secret redactors.
    pub fn synthetic_redaction_token(&mut self) -> String {
        let prefix = ["ghp", "_"].concat();
        let body = self.hex(36);
        format!("{prefix}{body}")
    }

    /// Symmetric triangular distribution around `center_value` +/- `spread_value`.
    pub fn series(
        &mut self,
        count: usize,
        center_value: f64,
        spread_value: f64,
        floor_value: f64,
    ) -> Vec<f64> {
        let mut samples = Vec::with_capacity(count);
        for _ in 0..count {
            let centered_noise = self.next_fraction() + self.next_fraction() - 1.0;
            let raw = (center_value + centered_noise * spread_value).max(floor_value);
            let rounded = (raw * 100.0).round() / 100.0;
            samples.push(rounded);
        }
        samples
    }
}
