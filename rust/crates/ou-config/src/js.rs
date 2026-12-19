//! Strings as JavaScript reads them, for values the Node release reads:
//! what `String.prototype.trim` takes away, lengths and cuts in UTF-16
//! code units, which `length` and `substring` count, and numbers as
//! `Number(text)` reads them and `String(number)` writes them.

/// Whether `ch` is white space to JavaScript: what `trim` takes away, and
/// what `\s` matches in a regular expression.
pub fn is_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

/// `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.substring(0, max)`, as the Node release writes it to PostgreSQL: a
/// character the cut splits in two leaves its first half, which Node writes
/// as U+FFFD.
pub fn substring(text: &str, max: usize) -> String {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            let mut cut = text[..index].to_string();
            if units < max {
                cut.push('\u{fffd}');
            }
            return cut;
        }
        units += width;
    }
    text.to_string()
}

/// JavaScript's `Number(text)`: the text without its surrounding white
/// space read as a decimal (`1e3`, `.5`, `-2`), `Infinity`, or an unsigned
/// `0x` / `0o` / `0b` literal; empty text is `0`, anything else `NaN`.
pub fn number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    if let Some(value) = radix_literal(text) {
        return value;
    }
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_decimal_literal(unsigned) {
        return f64::NAN;
    }
    unsigned
        .parse::<f64>()
        .map(|value| sign * value)
        .unwrap_or(f64::NAN)
}

/// `0x1f`, `0o17`, `0b101`: `None` when the text is not one, and `NaN` when
/// it starts like one but has a digit its base does not.
fn radix_literal(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'0' {
        return None;
    }
    let radix = match bytes[1] {
        b'x' | b'X' => 16,
        b'o' | b'O' => 8,
        b'b' | b'B' => 2,
        _ => return None,
    };
    let digits = &text[2..];
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    let mut value = 0.0f64;
    for ch in digits.chars() {
        match ch.to_digit(radix) {
            Some(digit) => value = value * f64::from(radix) + f64::from(digit),
            None => return Some(f64::NAN),
        }
    }
    Some(value)
}

/// `StrUnsignedDecimalLiteral`: digits with an optional fraction (at least
/// one digit in all), then an optional exponent.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut digits = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

/// JavaScript's `Number.isSafeInteger(value)`: a whole number no float
/// rounds, from -(2^53 - 1) to 2^53 - 1.
pub fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// JavaScript's `String(number)`: `NaN`, `Infinity`, an integer without a
/// fraction, and the shortest digits that read back as the same number, in
/// exponent form below `1e-6` and from `1e21`.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // Rust's `{:e}` writes the shortest digits that read back as the same number.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let k = digits.len() as i64;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exponent_sign = if n - 1 < 0 { "-" } else { "+" };
        let (first, rest) = digits.split_at(1);
        if rest.is_empty() {
            format!("{first}e{exponent_sign}{}", (n - 1).abs())
        } else {
            format!("{first}.{rest}e{exponent_sign}{}", (n - 1).abs())
        }
    };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_number_reads_them() {
        assert_eq!(number(" 42 "), 42.0);
        assert_eq!(number("-0010"), -10.0);
        assert_eq!(number("+5"), 5.0);
        assert_eq!(number("1e3"), 1000.0);
        assert_eq!(number(".5"), 0.5);
        assert_eq!(number("5."), 5.0);
        assert_eq!(number("0x1f"), 31.0);
        assert_eq!(number("0b101"), 5.0);
        assert_eq!(number("0o17"), 15.0);
        assert_eq!(number(""), 0.0);
        assert_eq!(number("-Infinity"), f64::NEG_INFINITY);
        for not_a_number in [
            "1_000", "12px", "0x", "0x1g", "-0x10", "e3", ".", "1e", "infinity",
        ] {
            assert!(number(not_a_number).is_nan(), "{not_a_number}");
        }
    }

    #[test]
    fn numbers_are_written_as_string_writes_them() {
        assert_eq!(number_to_string(10.0), "10");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(1.5), "1.5");
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(0.000_001), "0.000001");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(
            number_to_string(123_456_789_012_345_680_000.0),
            "123456789012345680000"
        );
        assert_eq!(number_to_string(-2.5e-8), "-2.5e-8");
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::INFINITY), "Infinity");
        assert!(is_safe_integer(9_007_199_254_740_991.0));
        assert!(!is_safe_integer(9_007_199_254_740_992.0));
        assert!(!is_safe_integer(1.5));
        assert!(is_safe_integer(-0.0));
    }

    #[test]
    fn trim_takes_away_what_javascript_takes_away() {
        assert_eq!(trim("\u{feff}\u{a0} value\t\u{3000}"), "value");
        // Not white space to JavaScript, though it is to Rust.
        assert_eq!(trim("\u{85}value\u{85}"), "\u{85}value\u{85}");
        assert_eq!(trim("   "), "");
        assert!(is_whitespace('\u{2005}'));
        assert!(!is_whitespace('x'));
    }

    #[test]
    fn lengths_and_cuts_count_utf16_code_units() {
        assert_eq!(utf16_len("a😀b"), 4);
        assert_eq!(substring("abc", 2), "ab");
        assert_eq!(substring("abc", 5), "abc");
        assert_eq!(substring("a😀b", 3), "a😀");
        // The cut falls inside the pair: its first half, written as U+FFFD.
        assert_eq!(substring("a😀b", 2), "a\u{fffd}");
        assert_eq!(substring("😀", 0), "");
    }
}
