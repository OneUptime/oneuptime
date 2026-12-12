//! Text read the way Node reads it, for answers that must match the Node services.

/// JavaScript's `\s`, and what `String.prototype.trim` takes off: Unicode's spaces
/// and line breaks and the byte-order mark, but not U+0085, which Rust's
/// `char::is_whitespace` counts.
pub(crate) fn is_javascript_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(is_javascript_space)
}

/// `ObjectID.isValidUUID` (`Types/ObjectID.ts`): the hyphenated form only, hex
/// digits in any case. `Uuid::parse_str` also takes the simple, braced and URN
/// forms, which Node refuses.
pub(crate) fn is_hyphenated_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// `Number(text)` when that is a whole number from 0 to `Number.MAX_SAFE_INTEGER`,
/// as `parseNumberEnvVar(name, default, { min: 0, isInteger: true })` keeps it:
/// decimal digits with an optional sign, fraction and exponent, or `0x`, `0o` or
/// `0b` digits, with JavaScript's spaces around them. `None` for anything else,
/// blank text included, which that parser answers with its default.
pub(crate) fn js_whole_number(text: &str) -> Option<u64> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    let text = js_trim(text);
    let radix = match text.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    let value = match radix {
        Some(radix) => {
            let digits = &text[2..];
            if !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            u64::from_str_radix(digits, radix).ok()?
        }
        None => {
            // Rust's float grammar is JavaScript's StrDecimalLiteral for every finite
            // value; the infinities and NaN it also reads are refused below.
            let number: f64 = text.parse().ok()?;
            if number.fract() != 0.0 || !(0.0..=MAX_SAFE_INTEGER as f64).contains(&number) {
                return None;
            }
            number as u64
        }
    };
    (value <= MAX_SAFE_INTEGER).then_some(value)
}
