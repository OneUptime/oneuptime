//! Built-in ECMAScript formatting, encoding, Intl, and Axios body helpers for `ou-sandbox`.

use crate::error::SandboxError;
use crate::host::{HostRuntime, MemoryTracker};
use crate::http_bridge::HttpBudgetTracker;
use crate::js::date;
use crate::js::json;
use crate::js::value::{is_symbol_property_key, number_to_js_string, IntlFormatter, JsValue};
use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::de::IgnoredAny;
use std::collections::BTreeMap;

/// Characters left unescaped by `encodeURI` (ECMA-262 §19.2.6.4).
const URI_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b';')
    .remove(b',')
    .remove(b'/')
    .remove(b'?')
    .remove(b':')
    .remove(b'@')
    .remove(b'&')
    .remove(b'=')
    .remove(b'+')
    .remove(b'$')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')')
    .remove(b'#');

/// Reserved characters that `decodeURI` MUST keep percent-encoded.
fn is_uri_reserved(byte: u8) -> bool {
    matches!(
        byte,
        b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
    )
}

/// ECMAScript `encodeURI(text)`.
pub fn encode_uri(text: &str) -> String {
    utf8_percent_encode(text, URI_SET).to_string()
}

/// ECMAScript `decodeURI(text)` — decodes valid UTF-8 percent escapes except reserved URI chars.
pub fn decode_uri(text: &str) -> Result<String, SandboxError> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let first = decode_hex_pair(bytes, i + 1)?;
        if first < 0x80 {
            if is_uri_reserved(first) {
                out.extend_from_slice(&bytes[i..i + 3]);
            } else {
                out.push(first);
            }
            i += 3;
            continue;
        }
        // Multi-byte UTF-8 sequence must be entirely percent-encoded and valid UTF-8.
        let width = if (first & 0xe0) == 0xc0 {
            2
        } else if (first & 0xf0) == 0xe0 {
            3
        } else if (first & 0xf8) == 0xf0 {
            4
        } else {
            return Err(SandboxError::RuntimeError(
                "URIError: URI malformed".to_string(),
            ));
        };
        let mut seq = [0u8; 4];
        seq[0] = first;
        let mut pos = i + 3;
        for slot in seq.iter_mut().take(width).skip(1) {
            if bytes.get(pos) != Some(&b'%') {
                return Err(SandboxError::RuntimeError(
                    "URIError: URI malformed".to_string(),
                ));
            }
            let b = decode_hex_pair(bytes, pos + 1)?;
            if (b & 0xc0) != 0x80 {
                return Err(SandboxError::RuntimeError(
                    "URIError: URI malformed".to_string(),
                ));
            }
            *slot = b;
            pos += 3;
        }
        if std::str::from_utf8(&seq[..width]).is_err() {
            return Err(SandboxError::RuntimeError(
                "URIError: URI malformed".to_string(),
            ));
        }
        out.extend_from_slice(&seq[..width]);
        i = pos;
    }
    String::from_utf8(out)
        .map_err(|_| SandboxError::RuntimeError("URIError: URI malformed".to_string()))
}

fn decode_hex_pair(bytes: &[u8], start: usize) -> Result<u8, SandboxError> {
    let hi = bytes
        .get(start)
        .and_then(|&b| char::from(b).to_digit(16))
        .ok_or_else(|| SandboxError::RuntimeError("URIError: URI malformed".to_string()))?;
    let lo = bytes
        .get(start + 1)
        .and_then(|&b| char::from(b).to_digit(16))
        .ok_or_else(|| SandboxError::RuntimeError("URIError: URI malformed".to_string()))?;
    Ok(((hi << 4) | lo) as u8)
}

/// Annex B `escape(text)`.
pub fn js_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for unit in text.encode_utf16() {
        let ch = u32::from(unit);
        if ch < 128
            && matches!(
                ch as u8,
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'@' | b'*' | b'_' | b'+' | b'-' | b'.' | b'/'
            )
        {
            out.push(char::from(ch as u8));
        } else if ch < 256 {
            out.push_str(&format!("%{ch:02X}"));
        } else {
            out.push_str(&format!("%u{ch:04X}"));
        }
    }
    out
}

/// Annex B `unescape(text)`.
pub fn js_unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if bytes.get(i + 1) == Some(&b'u') && i + 6 <= bytes.len() {
                if let Some(hex_str) = text.get(i + 2..i + 6) {
                    if let Ok(val) = u16::from_str_radix(hex_str, 16) {
                        units.push(val);
                        i += 6;
                        continue;
                    }
                }
            }
            if i + 3 <= bytes.len() {
                if let Some(hex_str) = text.get(i + 1..i + 3) {
                    if let Ok(val) = u16::from_str_radix(hex_str, 16) {
                        units.push(val);
                        i += 3;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or_default();
        let mut buf = [0u16; 2];
        units.extend_from_slice(ch.encode_utf16(&mut buf));
        i += ch.len_utf8();
    }
    char::decode_utf16(units)
        .map(|r| r.unwrap_or('\u{fffd}'))
        .collect()
}

/// Formats an IEEE-754 number in `radix` (2..=36), including fractional digits
/// (e.g., `Math.random().toString(36).slice(2)` -> base-36 fractional digits).
pub fn format_number_radix(n: f64, radix: u32) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if radix == 10 || !n.is_finite() {
        return number_to_js_string(n);
    }
    if n == 0.0 {
        return "0".to_string();
    }
    let neg = n < 0.0;
    let abs = n.abs();
    let base = f64::from(radix);

    // Integer part (handles magnitudes beyond u128 via floating division).
    let mut int_part = abs.trunc();
    let mut int_digits = Vec::new();
    if int_part == 0.0 {
        int_digits.push(b'0');
    } else if int_part < 1e30 {
        let mut int = int_part as u128;
        let base_u = u128::from(radix);
        while int > 0 {
            int_digits.push(DIGITS[(int % base_u) as usize]);
            int /= base_u;
        }
        int_digits.reverse();
    } else {
        while int_part >= 1.0 {
            let rem = (int_part % base) as usize;
            int_digits.push(DIGITS[rem.min(35)]);
            int_part = (int_part / base).floor();
        }
        int_digits.reverse();
    }

    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&String::from_utf8_lossy(&int_digits));

    // Fractional part using IEEE-754 half-ULP stopping delta (shortest base-r representation).
    let mut frac = abs - abs.trunc();
    if frac > 0.0 {
        let next_up = f64::from_bits(abs.to_bits().saturating_add(1));
        let mut delta = ((next_up - abs) * 0.5).max(f64::MIN_POSITIVE);
        out.push('.');
        for _ in 0..54 {
            frac *= base;
            delta *= base;
            let mut digit = frac.floor() as usize;
            frac -= digit as f64;
            if frac < delta || (1.0 - frac) < delta {
                if frac >= 0.5 && digit + 1 < radix as usize {
                    digit += 1;
                }
                out.push(char::from(DIGITS[digit.min(35)]));
                break;
            }
            out.push(char::from(DIGITS[digit.min(35)]));
            if frac == 0.0 {
                break;
            }
        }
    }
    out
}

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

/// ECMAScript `Number.prototype.toExponential(fractionDigits)`.
pub fn format_number_exponential(n: f64, digits: Option<usize>) -> String {
    if !n.is_finite() {
        return number_to_js_string(n);
    }
    let raw = match digits {
        Some(prec) => format!("{n:.prec$e}"),
        None => format!("{n:e}"),
    };
    normalize_exponent_sign(&raw)
}

/// ECMAScript `Number.prototype.toPrecision(precision)`.
pub fn format_number_precision(n: f64, precision: usize) -> String {
    if !n.is_finite() {
        return number_to_js_string(n);
    }
    if n == 0.0 {
        return format_fixed_digits("0", precision.saturating_sub(1), false);
    }
    let abs = n.abs();
    let exp = abs.log10().floor() as i32;
    if exp < -6 || exp >= precision as i32 {
        return format_number_exponential(n, Some(precision.saturating_sub(1)));
    }
    let frac_digits = (precision as i32 - 1 - exp).max(0) as usize;
    format_number_to_fixed(n, frac_digits)
}

fn normalize_exponent_sign(s: &str) -> String {
    if let Some((mantissa, exp)) = s.split_once('e') {
        if exp.starts_with('-') || exp.starts_with('+') {
            format!("{mantissa}e{exp}")
        } else {
            format!("{mantissa}e+{exp}")
        }
    } else {
        s.to_string()
    }
}

/// Formats a timestamp with `Intl.DateTimeFormat`.
pub fn format_intl_date(formatter: &IntlFormatter, ms: f64) -> Result<String, SandboxError> {
    let IntlFormatter::DateTimeFormat {
        time_zone,
        date_style,
        time_style,
        options,
        ..
    } = formatter
    else {
        return Ok(String::new());
    };
    if !ms.is_finite() {
        return Err(SandboxError::RuntimeError(
            "RangeError: Invalid time value".to_string(),
        ));
    }
    let utc = DateTime::<Utc>::from_timestamp_millis(ms.trunc() as i64)
        .ok_or_else(|| SandboxError::RuntimeError("RangeError: Invalid time value".to_string()))?;
    let offset = resolve_iana_offset_seconds(time_zone.as_deref(), utc);
    let fixed = FixedOffset::east_opt(offset).unwrap_or_else(|| {
        FixedOffset::east_opt(0)
            .unwrap_or(FixedOffset::west_opt(0).unwrap_or(utc.fixed_offset().offset().to_owned()))
    });
    let dt = utc.with_timezone(&fixed);

    if date_style.is_some() || time_style.is_some() {
        let mut pieces = Vec::new();
        if let Some(ds) = date_style.as_deref() {
            let m_short = MONTH_SHORT[(dt.month() - 1) as usize];
            let m_long = MONTH_LONG[(dt.month() - 1) as usize];
            let wd_long = WEEKDAY_LONG[dt.weekday().num_days_from_sunday() as usize];
            pieces.push(match ds {
                "full" => format!("{wd_long}, {m_long} {}, {}", dt.day(), dt.year()),
                "long" => format!("{m_long} {}, {}", dt.day(), dt.year()),
                "medium" => format!("{m_short} {}, {}", dt.day(), dt.year()),
                _ => format!("{}/{}/{}", dt.month(), dt.day(), dt.year() % 100),
            });
        }
        if let Some(ts) = time_style.as_deref() {
            let (h12, ampm) = hour12(dt.hour());
            pieces.push(match ts {
                "short" => format!("{h12}:{:02} {ampm}", dt.minute()),
                "medium" => format!("{h12}:{:02}:{:02} {ampm}", dt.minute(), dt.second()),
                _ => format!(
                    "{h12}:{:02}:{:02} {ampm} {}",
                    dt.minute(),
                    dt.second(),
                    time_zone.as_deref().unwrap_or("UTC")
                ),
            });
        }
        return Ok(pieces.join(", "));
    }

    let has_date_opts = options.contains_key("year")
        || options.contains_key("month")
        || options.contains_key("day")
        || options.contains_key("weekday");
    let has_time_opts = options.contains_key("hour")
        || options.contains_key("minute")
        || options.contains_key("second");

    if !has_date_opts && !has_time_opts {
        return Ok(format!("{}/{}/{}", dt.month(), dt.day(), dt.year()));
    }

    let mut date_part = String::new();
    if let Some(wd) = options.get("weekday").map(String::as_str) {
        let idx = dt.weekday().num_days_from_sunday() as usize;
        let label = match wd {
            "long" => WEEKDAY_LONG[idx],
            "narrow" => &WEEKDAY_SHORT[idx][..1],
            _ => WEEKDAY_SHORT[idx],
        };
        date_part.push_str(label);
    }
    let month_opt = options.get("month").map(String::as_str);
    let day_opt = options.get("day").map(String::as_str);
    let year_opt = options.get("year").map(String::as_str);
    if month_opt.is_some() || day_opt.is_some() || year_opt.is_some() {
        if !date_part.is_empty() {
            date_part.push_str(", ");
        }
        let textual_month = matches!(month_opt, Some("long" | "short" | "narrow"));
        if textual_month {
            let idx = (dt.month() - 1) as usize;
            let m = match month_opt {
                Some("long") => MONTH_LONG[idx],
                Some("narrow") => &MONTH_SHORT[idx][..1],
                _ => MONTH_SHORT[idx],
            };
            date_part.push_str(m);
            if let Some(d_fmt) = day_opt {
                date_part.push(' ');
                if d_fmt == "2-digit" {
                    date_part.push_str(&format!("{:02}", dt.day()));
                } else {
                    date_part.push_str(&dt.day().to_string());
                }
            }
            if let Some(y_fmt) = year_opt {
                date_part.push_str(", ");
                if y_fmt == "2-digit" {
                    date_part.push_str(&format!("{:02}", dt.year() % 100));
                } else {
                    date_part.push_str(&dt.year().to_string());
                }
            }
        } else {
            let mut segs = Vec::new();
            if let Some(m_fmt) = month_opt {
                segs.push(if m_fmt == "2-digit" {
                    format!("{:02}", dt.month())
                } else {
                    dt.month().to_string()
                });
            }
            if let Some(d_fmt) = day_opt {
                segs.push(if d_fmt == "2-digit" {
                    format!("{:02}", dt.day())
                } else {
                    dt.day().to_string()
                });
            }
            if let Some(y_fmt) = year_opt {
                segs.push(if y_fmt == "2-digit" {
                    format!("{:02}", dt.year() % 100)
                } else {
                    dt.year().to_string()
                });
            }
            date_part.push_str(&segs.join("/"));
        }
    }

    let mut time_part = String::new();
    if has_time_opts {
        let use_12 = options
            .get("hour12")
            .map(|v| v == "true")
            .unwrap_or_else(|| {
                options
                    .get("hourCycle")
                    .is_none_or(|c| c == "h12" || c == "h11")
            });
        let mut t_segs = Vec::new();
        let mut ampm_suffix = None;
        if let Some(h_fmt) = options.get("hour").map(String::as_str) {
            if use_12 {
                let (h12, ap) = hour12(dt.hour());
                ampm_suffix = Some(ap);
                t_segs.push(if h_fmt == "2-digit" {
                    format!("{h12:02}")
                } else {
                    h12.to_string()
                });
            } else {
                t_segs.push(if h_fmt == "2-digit" {
                    format!("{:02}", dt.hour())
                } else {
                    dt.hour().to_string()
                });
            }
        }
        if options.contains_key("minute") {
            t_segs.push(format!("{:02}", dt.minute()));
        }
        if options.contains_key("second") {
            t_segs.push(format!("{:02}", dt.second()));
        }
        time_part = t_segs.join(":");
        if let Some(ap) = ampm_suffix {
            time_part.push(' ');
            time_part.push_str(ap);
        }
    }

    if date_part.is_empty() {
        Ok(time_part)
    } else if time_part.is_empty() {
        Ok(date_part)
    } else {
        Ok(format!("{date_part}, {time_part}"))
    }
}

fn hour12(h24: u32) -> (u32, &'static str) {
    let ap = if h24 < 12 { "AM" } else { "PM" };
    let h = match h24 % 12 {
        0 => 12,
        other => other,
    };
    (h, ap)
}

fn resolve_iana_offset_seconds(tz: Option<&str>, _utc: DateTime<Utc>) -> i32 {
    match tz.unwrap_or("UTC") {
        "UTC" | "Etc/UTC" | "GMT" | "Europe/London" => 0,
        "America/New_York" | "EST" => -5 * 3600,
        "EDT" => -4 * 3600,
        "America/Chicago" | "CST" => -6 * 3600,
        "America/Denver" | "MST" => -7 * 3600,
        "America/Los_Angeles" | "PST" => -8 * 3600,
        "Europe/Paris" | "Europe/Berlin" | "CET" => 3600,
        "Asia/Kolkata" | "Asia/Calcutta" => 5 * 3600 + 1800,
        "Asia/Shanghai" | "Asia/Singapore" => 8 * 3600,
        "Asia/Tokyo" => 9 * 3600,
        "Australia/Sydney" => 10 * 3600,
        other => {
            // Support `+HH:MM` / `-HH:MM` fixed offset strings.
            if let Some(rest) = other.strip_prefix('+') {
                parse_hhmm_offset(rest).unwrap_or(0)
            } else if let Some(rest) = other.strip_prefix('-') {
                -parse_hhmm_offset(rest).unwrap_or(0)
            } else {
                0
            }
        }
    }
}

fn parse_hhmm_offset(s: &str) -> Option<i32> {
    let (h, m) = s.split_once(':').unwrap_or((s, "0"));
    let h = h.parse::<i32>().ok()?;
    let m = m.parse::<i32>().ok()?;
    Some(h * 3600 + m * 60)
}

const MONTH_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTH_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAY_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const WEEKDAY_LONG: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Formats a number with `Intl.NumberFormat`.
pub fn format_intl_number(formatter: &IntlFormatter, n: f64) -> String {
    let IntlFormatter::NumberFormat {
        style,
        currency,
        minimum_fraction_digits,
        maximum_fraction_digits,
        use_grouping,
        ..
    } = formatter
    else {
        return number_to_js_string(n);
    };
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n < 0.0 { "-∞" } else { "∞" }.to_string();
    }
    let scaled = if style == "percent" { n * 100.0 } else { n };
    let default_min = if style == "currency" { 2 } else { 0 };
    let default_max = if style == "currency" {
        2
    } else if style == "percent" {
        0
    } else {
        3
    };
    let min_frac = minimum_fraction_digits.unwrap_or(default_min);
    let max_frac = maximum_fraction_digits.unwrap_or(default_max).max(min_frac);

    let fixed = format_number_to_fixed(scaled.abs(), max_frac);
    let (int_part, frac_part) = fixed.split_once('.').unwrap_or((fixed.as_str(), ""));
    let trimmed_frac = if frac_part.len() > min_frac {
        let mut end = frac_part.len();
        while end > min_frac && frac_part.as_bytes().get(end - 1) == Some(&b'0') {
            end -= 1;
        }
        &frac_part[..end]
    } else {
        frac_part
    };

    let grouped_int = if *use_grouping && int_part.len() > 3 {
        let mut rev = String::with_capacity(int_part.len() + int_part.len() / 3);
        for (idx, ch) in int_part.chars().rev().enumerate() {
            if idx > 0 && idx % 3 == 0 {
                rev.push(',');
            }
            rev.push(ch);
        }
        rev.chars().rev().collect()
    } else {
        int_part.to_string()
    };

    let number_str = if trimmed_frac.is_empty() {
        grouped_int
    } else {
        format!("{grouped_int}.{trimmed_frac}")
    };

    let neg = scaled < 0.0 && number_str != "0";
    let sign = if neg { "-" } else { "" };
    match style.as_str() {
        "currency" => {
            let sym = match currency
                .as_deref()
                .unwrap_or("USD")
                .to_ascii_uppercase()
                .as_str()
            {
                "USD" => "$".to_string(),
                "EUR" => "€".to_string(),
                "GBP" => "£".to_string(),
                "JPY" | "CNY" => "¥".to_string(),
                "INR" => "₹".to_string(),
                other => format!("{other}\u{00a0}"),
            };
            format!("{sign}{sym}{number_str}")
        }
        "percent" => format!("{sign}{number_str}%"),
        _ => format!("{sign}{number_str}"),
    }
}

/// Encodes an Axios request body directly from the `JsValue` (preserving JS
/// property insertion order, URL-encoding plain objects when `Content-Type` is
/// `application/x-www-form-urlencoded`, building multipart payloads for
/// `multipart/form-data`, and JSON-encoding numbers, booleans and strings that
/// are not JSON yet when explicit `application/json` is set).
pub fn encode_axios_body(
    raw_body: Option<&JsValue>,
    headers: &mut BTreeMap<String, String>,
    effective_verb: &str,
    host: &HostRuntime,
) -> Result<Option<Vec<u8>>, SandboxError> {
    let memory = &host.memory;
    let content_type_key = headers
        .keys()
        .find(|k| k.eq_ignore_ascii_case("content-type"))
        .cloned();
    // axios looks for these names just so (`transformRequest` in its defaults).
    let names_type = |name: &str| {
        let content_type = content_type_key.as_deref().and_then(|key| headers.get(key));
        content_type.is_some_and(|content_type| content_type.contains(name))
    };
    let is_explicit_json = names_type("application/json");
    let is_explicit_form = names_type("application/x-www-form-urlencoded");
    let is_explicit_multipart = names_type("multipart/form-data");

    let body_bytes: Option<Vec<u8>> = match raw_body {
        None | Some(JsValue::Undefined) => None,
        Some(JsValue::Null) => {
            if is_explicit_json {
                Some(b"null".to_vec())
            } else {
                None
            }
        }
        Some(JsValue::Bytes(bytes)) => Some(bytes.to_vec()),
        Some(JsValue::String(s)) => {
            if is_explicit_json {
                // A text that is JSON already goes out as it is.
                if serde_json::from_str::<IgnoredAny>(s).is_ok() {
                    Some(s.trim().as_bytes().to_vec())
                } else {
                    let mut out = String::new();
                    stringify_body_js(&mut out, &JsValue::String(s.clone()), memory)?;
                    Some(out.into_bytes())
                }
            } else if s.is_empty() {
                None
            } else {
                Some(s.as_bytes().to_vec())
            }
        }
        Some(val @ (JsValue::Number(_) | JsValue::Bool(_))) => {
            if is_explicit_json {
                let mut out = String::new();
                stringify_body_js(&mut out, val, memory)?;
                Some(out.into_bytes())
            } else if !val.is_truthy() {
                None
            } else {
                return Err(SandboxError::HttpError(
                    "Data after transformation must be a string, an ArrayBuffer, a Buffer, or a Stream"
                        .to_string(),
                ));
            }
        }
        Some(JsValue::Object(cell)) if is_explicit_form => {
            let entries = cell.lock().enumerable_entries_cloned();
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for (mut name, value) in entries {
                if is_symbol_property_key(&name) || matches!(value, JsValue::Undefined) {
                    continue;
                }
                append_form_value(&mut form, &mut name, &value, &host.http_budget)?;
            }
            Some(form.finish().into_bytes())
        }
        Some(JsValue::Object(cell)) if is_explicit_multipart => {
            let boundary = "----OneUptimeFormBoundary7MA4YWxkTrZu0gW";
            let entries = cell.lock().enumerable_entries_cloned();
            let mut body = Vec::new();
            for (k, v) in entries {
                if is_symbol_property_key(&k) || matches!(v, JsValue::Undefined) {
                    continue;
                }
                body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n").as_bytes(),
                );
                match v {
                    JsValue::Bytes(b) => body.extend_from_slice(&b),
                    other => body.extend_from_slice(other.to_js_string().as_bytes()),
                }
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            if let Some(key) = content_type_key.as_deref() {
                let has_boundary = headers
                    .get(key)
                    .is_some_and(|v| v.to_ascii_lowercase().contains("boundary="));
                if !has_boundary {
                    headers.insert(
                        key.to_string(),
                        format!("multipart/form-data; boundary={boundary}"),
                    );
                }
            }
            Some(body)
        }
        Some(other) => {
            if content_type_key.is_none() {
                headers.insert("content-type".to_string(), "application/json".to_string());
            }
            let mut out = String::new();
            if !stringify_body_js(&mut out, other, memory)? {
                None
            } else {
                Some(out.into_bytes())
            }
        }
    };

    let has_ct = headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("content-type"));
    if matches!(effective_verb, "POST" | "PUT" | "PATCH") && !has_ct {
        headers.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
    }
    Ok(body_bytes)
}

fn stringify_body_js(
    out: &mut String,
    value: &JsValue,
    memory: &MemoryTracker,
) -> Result<bool, SandboxError> {
    let room = memory.room();
    match json::stringify_into(out, value, "", room) {
        Ok(written) => Ok(written),
        Err(json::StringifyError::TooLong) => Err(memory.out_of_room(room.saturating_add(1))),
        Err(json::StringifyError::Circular) => Err(SandboxError::RuntimeError(
            "TypeError: Converting circular structure to JSON".to_string(),
        )),
        Err(json::StringifyError::BigInt) => Err(SandboxError::RuntimeError(
            "TypeError: Do not know how to serialize a BigInt".to_string(),
        )),
    }
}

/// Adds the values of `value` to `form`, each under `name` and its own way in `value`. Counted in
/// `budget`.
fn append_form_value(
    form: &mut url::form_urlencoded::Serializer<'_, String>,
    name: &mut String,
    value: &JsValue,
    budget: &HttpBudgetTracker,
) -> Result<(), SandboxError> {
    let outer = name.len();
    match value {
        JsValue::Null => {
            budget.send_field(name, "")?;
            form.append_pair(name, "");
        }
        JsValue::Array(cell) => {
            name.push_str("[]");
            for item in cell.snapshot() {
                append_form_value(form, name, &item, budget)?;
            }
        }
        JsValue::Object(cell) => {
            for (key, item) in cell.lock().enumerable_entries_cloned() {
                if !is_symbol_property_key(&key) && !matches!(item, JsValue::Undefined) {
                    name.extend(["[", &key, "]"]);
                    append_form_value(form, name, &item, budget)?;
                    name.truncate(outer);
                }
            }
        }
        other => {
            let text = other.to_js_string();
            budget.send_field(name, &text)?;
            form.append_pair(name, &text);
        }
    }
    name.truncate(outer);
    Ok(())
}

/// Formats a `Date` using `date::*` or falls back to `to_js_string`.
pub fn format_date_method(
    time: f64,
    method: &str,
    args: &[JsValue],
) -> Option<Result<JsValue, SandboxError>> {
    match method {
        "getTime" | "valueOf" => Some(Ok(JsValue::Number(time))),
        "toISOString" => Some(date::iso_string(time).map(JsValue::string).ok_or_else(|| {
            SandboxError::RuntimeError("RangeError: Invalid time value".to_string())
        })),
        "toJSON" => Some(Ok(date::iso_string(time)
            .map(JsValue::string)
            .unwrap_or(JsValue::Null))),
        "toString" => Some(Ok(JsValue::string(date::display_string(time)))),
        "toDateString" => Some(Ok(JsValue::string(date::date_string(time)))),
        "toTimeString" => Some(Ok(JsValue::string(date::time_string(time)))),
        "toUTCString" | "toGMTString" => Some(Ok(JsValue::string(date::utc_string(time)))),
        "toLocaleString" => Some(Ok(JsValue::string(date::locale_string(time)))),
        "toLocaleDateString" => Some(Ok(JsValue::string(date::locale_date_string(time)))),
        "toLocaleTimeString" => Some(Ok(JsValue::string(date::locale_time_string(time)))),
        "getTimezoneOffset" => Some(Ok(JsValue::Number(if time.is_finite() {
            0.0
        } else {
            f64::NAN
        }))),
        "getFullYear" | "getUTCFullYear" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.year as f64),
        ))),
        "getYear" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| (p.year - 1900) as f64),
        ))),
        "getMonth" | "getUTCMonth" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.month as f64),
        ))),
        "getDate" | "getUTCDate" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.day as f64),
        ))),
        "getDay" | "getUTCDay" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.weekday as f64),
        ))),
        "getHours" | "getUTCHours" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.hours as f64),
        ))),
        "getMinutes" | "getUTCMinutes" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.minutes as f64),
        ))),
        "getSeconds" | "getUTCSeconds" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.seconds as f64),
        ))),
        "getMilliseconds" | "getUTCMilliseconds" => Some(Ok(JsValue::Number(
            date::parts(time).map_or(f64::NAN, |p| p.ms as f64),
        ))),
        _ => {
            let _ = args;
            None
        }
    }
}

/// Computes the mutated timestamp for any `Date.prototype.set*` method.
pub fn compute_date_setter(time: f64, method: &str, args: &[JsValue]) -> Option<f64> {
    let nums: Vec<f64> = args.iter().map(JsValue::to_number).collect();
    let first = nums.first().copied().unwrap_or(f64::NAN);
    let second = nums.get(1).copied();
    let third = nums.get(2).copied();
    let fourth = nums.get(3).copied();
    Some(match method {
        "setTime" => date::time_clip(first),
        "setFullYear" | "setUTCFullYear" => date::set_full_year(time, first, second, third),
        "setYear" => {
            let y = if first.is_finite() {
                let yi = first.trunc();
                if (0.0..=99.0).contains(&yi) {
                    1900.0 + yi
                } else {
                    yi
                }
            } else {
                f64::NAN
            };
            date::set_full_year(time, y, None, None)
        }
        "setMonth" | "setUTCMonth" => date::set_month(time, first, second),
        "setDate" | "setUTCDate" => date::set_date(time, first),
        "setHours" | "setUTCHours" => date::set_hours(time, first, second, third, fourth),
        "setMinutes" | "setUTCMinutes" => date::set_minutes(time, first, second, third),
        "setSeconds" | "setUTCSeconds" => date::set_seconds(time, first, second),
        "setMilliseconds" | "setUTCMilliseconds" => date::set_milliseconds(time, first),
        _ => return None,
    })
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
    }

    #[test]
    fn to_string_radix_formats_floats() {
        assert_eq!(format_number_radix(0.5, 2), "0.1");
        assert_eq!(format_number_radix(0.25, 16), "0.4");
        let s = format_number_radix(0.123_456_789, 36);
        assert!(s.starts_with("0.") && s.len() > 5, "got {s}");
    }
}
