//! Strings as JavaScript reads them, for values the Node release reads:
//! what `String.prototype.trim` takes away, and lengths and cuts in UTF-16
//! code units, which `length` and `substring` count.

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

/// `Number(text)`, as JavaScript reads a text: a decimal written as JavaScript writes one (`1.5`,
/// `.25`, `5.`, `1e3`, `-0`), a whole number in hexadecimal, octal or binary (`0x1f`), and
/// `Infinity`, each with white space around it; `0` for nothing at all, `NaN` for anything else
/// (`15m`, `1e`, `inf`).
pub fn number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).map_or(f64::NAN, |whole| whole as f64);
        }
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let is_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let is_mantissa = match mantissa.split_once('.') {
        Some((whole, fraction)) => {
            (!whole.is_empty() || !fraction.is_empty()) && is_digits(whole) && is_digits(fraction)
        }
        None => !mantissa.is_empty() && is_digits(mantissa),
    };
    let is_exponent = exponent.is_none_or(|exponent| {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !digits.is_empty() && is_digits(digits)
    });
    if !is_mantissa || !is_exponent {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_reads_a_text_as_javascript_s_number_does() {
        assert_eq!(number(" 0.25 "), 0.25);
        assert_eq!(number(".5"), 0.5);
        assert_eq!(number("5."), 5.0);
        assert_eq!(number("1e3"), 1000.0);
        assert_eq!(number("-2"), -2.0);
        assert_eq!(number("+7"), 7.0);
        assert_eq!(number("0x10"), 16.0);
        assert_eq!(number(""), 0.0);
        assert!(number("15m").is_nan());
        assert!(number("1e").is_nan());
        assert!(number(".").is_nan());
        assert!(number("inf").is_nan());
        assert!(number("1,000").is_nan());
        assert!(number("Infinity").is_infinite());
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
