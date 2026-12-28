//! `toFixed` and `toPrecision`: a number with so many digits.

use crate::number::number_to_js_string;

/// Exact ECMAScript `Number.prototype.toFixed(digits)` using round-half-away-from-zero
/// on the exact IEEE-754 binary value (matching V8: `(2.5).toFixed(0) === "3"`,
/// `(1.125).toFixed(2) === "1.13"`, `(0.145).toFixed(2) === "0.14"`).
pub fn format_number_to_fixed(n: f64, digits: usize) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if n.abs() >= 1e21 {
        return number_to_js_string(n);
    }
    let neg = n < 0.0;
    let abs = n.abs();
    if abs == 0.0 {
        return format_fixed_digits("0", digits, false);
    }
    let bits = abs.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mantissa, exp2) = if biased == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), biased - 1075)
    };
    // Subnormals / tiny values far below 0.5 * 10^-digits round straight to zero.
    if exp2 < -400 {
        return format_fixed_digits("0", digits, false);
    }

    // Compute exact rounded integer `floor(mantissa * 2^exp2 * 10^digits + 1/2)`.
    let mut num = BigUint::from_u64(mantissa);
    for _ in 0..digits {
        num.mul_small(10);
    }
    let rounded = if exp2 >= 0 {
        num.shl_bits(exp2 as u32);
        num
    } else {
        // Divide `num` by `2^shift` with half-away-from-zero rounding.
        let shift = (-exp2) as u32;
        num.div_pow2_round_half_up(shift)
    };
    let raw = rounded.to_decimal();
    let is_zero = raw.bytes().all(|b| b == b'0');
    format_fixed_digits(&raw, digits, neg && !is_zero)
}

fn format_fixed_digits(raw: &str, digits: usize, neg: bool) -> String {
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if digits == 0 {
        out.push_str(raw);
        return out;
    }
    if raw.len() <= digits {
        out.push_str("0.");
        for _ in 0..(digits - raw.len()) {
            out.push('0');
        }
        out.push_str(raw);
    } else {
        let split = raw.len() - digits;
        out.push_str(&raw[..split]);
        out.push('.');
        out.push_str(&raw[split..]);
    }
    out
}

/// `Number.prototype.toPrecision(precision)`.
pub fn format_number_precision(n: f64, precision: usize) -> String {
    if !n.is_finite() {
        return number_to_js_string(n);
    }
    let after_the_first = precision.saturating_sub(1);
    if n == 0.0 {
        return format_fixed_digits("0", after_the_first, false);
    }
    // The power of ten is the rounded number's: 9.99 is "10" in two digits.
    let scientific = format!("{n:.after_the_first$e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent = exponent.parse::<i32>().unwrap_or(0);
    if exponent < -6 || exponent >= precision as i32 {
        let sign = if exponent < 0 { "" } else { "+" };
        return format!("{mantissa}e{sign}{exponent}");
    }
    format_number_to_fixed(n, (precision as i32 - 1 - exponent) as usize)
}

/// Minimal exact unsigned big integer in base 2^32 for `toFixed`.
struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    fn from_u64(v: u64) -> Self {
        let lo = v as u32;
        let hi = (v >> 32) as u32;
        if hi != 0 {
            Self {
                limbs: vec![lo, hi],
            }
        } else if lo != 0 {
            Self { limbs: vec![lo] }
        } else {
            Self { limbs: Vec::new() }
        }
    }

    fn mul_small(&mut self, m: u32) {
        let mut carry = 0u64;
        for limb in &mut self.limbs {
            let prod = u64::from(*limb) * u64::from(m) + carry;
            *limb = prod as u32;
            carry = prod >> 32;
        }
        if carry > 0 {
            self.limbs.push(carry as u32);
        }
    }

    fn add_one(&mut self) {
        let mut carry = 1u64;
        for limb in &mut self.limbs {
            let sum = u64::from(*limb) + carry;
            *limb = sum as u32;
            carry = sum >> 32;
            if carry == 0 {
                break;
            }
        }
        if carry > 0 {
            self.limbs.push(carry as u32);
        }
    }

    fn shl_bits(&mut self, bits: u32) {
        if self.limbs.is_empty() || bits == 0 {
            return;
        }
        let word_shift = (bits / 32) as usize;
        let bit_shift = bits % 32;
        if bit_shift > 0 {
            let mut carry = 0u32;
            for limb in &mut self.limbs {
                let next_carry = *limb >> (32 - bit_shift);
                *limb = (*limb << bit_shift) | carry;
                carry = next_carry;
            }
            if carry > 0 {
                self.limbs.push(carry);
            }
        }
        if word_shift > 0 {
            let mut shifted = vec![0u32; word_shift];
            shifted.extend_from_slice(&self.limbs);
            self.limbs = shifted;
        }
    }

    fn bit(&self, idx: usize) -> bool {
        let w = idx / 32;
        let b = idx % 32;
        self.limbs
            .get(w)
            .is_some_and(|&limb| ((limb >> b) & 1) != 0)
    }

    fn div_pow2_round_half_up(mut self, shift: u32) -> Self {
        if shift == 0 || self.limbs.is_empty() {
            return self;
        }
        let round_up = self.bit((shift - 1) as usize);
        let word_shift = (shift / 32) as usize;
        let bit_shift = shift % 32;
        if word_shift >= self.limbs.len() {
            self.limbs.clear();
        } else {
            self.limbs.drain(..word_shift);
            if bit_shift > 0 {
                let mut carry = 0u32;
                for limb in self.limbs.iter_mut().rev() {
                    let next_carry = *limb << (32 - bit_shift);
                    *limb = (*limb >> bit_shift) | carry;
                    carry = next_carry;
                }
            }
            while self.limbs.last() == Some(&0) {
                self.limbs.pop();
            }
        }
        if round_up {
            self.add_one();
        }
        self
    }

    fn to_decimal(&self) -> String {
        if self.limbs.is_empty() {
            return "0".to_string();
        }
        let mut copy = self.limbs.clone();
        let mut chunks: Vec<u32> = Vec::new();
        while !copy.is_empty() {
            let mut rem = 0u64;
            for limb in copy.iter_mut().rev() {
                let cur = (rem << 32) | u64::from(*limb);
                *limb = (cur / 1_000_000_000) as u32;
                rem = cur % 1_000_000_000;
            }
            while copy.last() == Some(&0) {
                copy.pop();
            }
            chunks.push(rem as u32);
        }
        let mut out = String::new();
        if let Some(&top) = chunks.last() {
            out.push_str(&top.to_string());
        }
        for &chunk in chunks.iter().rev().skip(1) {
            out.push_str(&format!("{chunk:09}"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_fixed_rounds_half_away_from_zero_like_v8() {
        assert_eq!(format_number_to_fixed(2.5, 0), "3");
        assert_eq!(format_number_to_fixed(-2.5, 0), "-3");
        assert_eq!(format_number_to_fixed(1.125, 2), "1.13");
        assert_eq!(format_number_to_fixed(0.145, 2), "0.14");
        assert_eq!(format_number_to_fixed(f64::INFINITY, 2), "Infinity");
        assert_eq!(format_number_to_fixed(f64::NAN, 2), "NaN");
        // Positive binary exponents exercise BigUint::shl_bits (word and bit shifts).
        assert_eq!(format_number_to_fixed(1e18, 2), "1000000000000000000.00");
        assert_eq!(format_number_to_fixed(1e20, 0), "100000000000000000000");
        assert_eq!(format_number_precision(1e16, 20), "10000000000000000.000");
        assert_eq!(format_number_precision(1e20, 21), "100000000000000000000");
    }

    #[test]
    fn a_number_has_as_many_digits_as_are_asked_for() {
        for (number, digits, text) in [
            (0.0, 2, "0.0"),
            (123.456, 4, "123.5"),
            (-0.000_123, 2, "-0.00012"),
            (0.000_000_12, 2, "1.2e-7"),
            (1234.5, 2, "1.2e+3"),
            (12.0, 2, "12"),
            // Rounded up to one digit more.
            (9.99, 2, "10"),
            (99.9, 2, "1.0e+2"),
            (0.999, 2, "1.0"),
            (f64::NEG_INFINITY, 2, "-Infinity"),
        ] {
            assert_eq!(format_number_precision(number, digits), text, "{number}");
        }
    }
}
