//! A line's key=value pairs, as Node's `parseKeyValuePairs` reads them
//! (`Utils/Log/KeyValueParser.ts`): for the Key=Value Parser processor of a log pipeline, and
//! for the syslog vendor parsers whose formats are pairs (Sophos, FortiGate).
//!
//! The walk is bounded: a line over [`MAX_KEY_VALUE_INPUT_LENGTH`] is not parsed, at most
//! [`MAX_KEY_VALUE_PAIRS`] keys are returned, a key over [`MAX_KEY_VALUE_KEY_LENGTH`] is
//! skipped and a value over [`MAX_KEY_VALUE_VALUE_LENGTH`] is cut. Lengths are in UTF-16 code
//! units, as Node counted them.

use crate::text::is_js_whitespace;

/// The key-value delimiter a processor that names none uses (`DEFAULT_KEY_VALUE_DELIMITER`).
pub const DEFAULT_KEY_VALUE_DELIMITER: &str = "=";
/// The longest line parsed into pairs, in UTF-16 units (`MAX_KEY_VALUE_INPUT_LENGTH`).
pub const MAX_KEY_VALUE_INPUT_LENGTH: usize = 32_768;
/// The most pairs one line adds (`MAX_KEY_VALUE_PAIRS`).
pub const MAX_KEY_VALUE_PAIRS: usize = 100;
/// The longest key kept; a longer one is skipped (`MAX_KEY_VALUE_KEY_LENGTH`).
pub const MAX_KEY_VALUE_KEY_LENGTH: usize = 256;
/// The longest value kept whole, in UTF-16 units; a longer one is cut
/// (`MAX_KEY_VALUE_VALUE_LENGTH`).
pub const MAX_KEY_VALUE_VALUE_LENGTH: usize = 4096;
/// The longest delimiter a processor takes, in UTF-16 units
/// (`MAX_KEY_VALUE_DELIMITER_LENGTH`).
pub const MAX_KEY_VALUE_DELIMITER_LENGTH: usize = 8;

/// A key=value processor's delimiter as Node takes it (`readDelimiter`):
/// none, or text of 1 to 8 characters with no quote or backslash; anything
/// else is refused with what Node tells the person who configured it.
fn read_delimiter(value: Option<&str>, name: &str) -> Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_empty() {
        return Err(format!("{name} cannot be empty."));
    }
    if value.encode_utf16().count() > MAX_KEY_VALUE_DELIMITER_LENGTH {
        return Err(format!(
            "{name} cannot be longer than {MAX_KEY_VALUE_DELIMITER_LENGTH} characters."
        ));
    }
    if value.contains(['"', '\'', '\\']) {
        return Err(format!(
            "{name} cannot contain quotes or backslashes - those mark quoted values."
        ));
    }
    Ok(Some(value.to_string()))
}

/// A key=value processor's delimiters, checked and filled in as Node's
/// `resolveKeyValueParserOptions` does: the pair delimiter (none splits on
/// any run of white space) and the key-value delimiter (`=` by default).
/// Delimiters that do not validate are refused with Node's words, and the
/// processor does not run.
pub fn resolve_key_value_parser_options(
    pair_delimiter: Option<&str>,
    key_value_delimiter: Option<&str>,
) -> Result<(Option<String>, String), String> {
    let pair = read_delimiter(pair_delimiter, "Pair delimiter")?;
    let key_value = read_delimiter(key_value_delimiter, "Key-value delimiter")?
        .unwrap_or_else(|| DEFAULT_KEY_VALUE_DELIMITER.to_string());
    if key_value.chars().all(is_js_whitespace) {
        return Err(
            "Key-value delimiter must contain a visible character, such as = or :.".to_string(),
        );
    }
    if let Some(pair) = &pair {
        if *pair == key_value {
            return Err("Pair delimiter and key-value delimiter must be different.".to_string());
        }
        if pair.contains(key_value.as_str()) || key_value.contains(pair.as_str()) {
            return Err(
                "Pair delimiter and key-value delimiter cannot contain one another.".to_string(),
            );
        }
    }
    Ok((pair, key_value))
}

/// Whether a UTF-16 unit is white space as JavaScript's `\s` reads it.
fn is_js_whitespace_unit(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(is_js_whitespace)
}

/// Whether `text` holds `needle` at `at`, in UTF-16 units (`startsWith`).
fn starts_with_at(text: &[u16], needle: &[u16], at: usize) -> bool {
    text.get(at..at + needle.len()) == Some(needle)
}

/// Whether a character may be in a key (`KEY_CHARACTER_REGEX`).
fn is_key_character(unit: u16) -> bool {
    u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphanumeric() || b"_.@-".contains(&byte))
}

/// Whether text is a whole key (`KEY_REGEX`): a letter or underscore, then
/// letters, digits and `. _ - @`.
fn is_key(text: &[u16]) -> bool {
    let Some((&first, rest)) = text.split_first() else {
        return false;
    };
    u8::try_from(first).is_ok_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && rest.iter().all(|unit| is_key_character(*unit))
}

/// The key a token stands for, or none (`toKey`): the token, or the key it
/// ends in once what is glued to its front is let go (`<30>device_name`).
fn to_key(raw_key: &[u16]) -> Option<String> {
    let mut key = raw_key;
    if !is_key(key) {
        let start = key
            .iter()
            .rposition(|unit| !is_key_character(*unit))
            .map_or(0, |at| at + 1);
        key = &key[start..];
        if !is_key(key) {
            return None;
        }
    }
    (key.len() <= MAX_KEY_VALUE_KEY_LENGTH).then(|| String::from_utf16_lossy(key))
}

/// A value cut to [`MAX_KEY_VALUE_VALUE_LENGTH`] units, never between the
/// halves of a surrogate pair (`capValue`).
fn cap_value(value: &[u16]) -> String {
    if value.len() <= MAX_KEY_VALUE_VALUE_LENGTH {
        return String::from_utf16_lossy(value);
    }
    let mut end = MAX_KEY_VALUE_VALUE_LENGTH;
    if (0xd800..=0xdbff).contains(&value[end - 1]) {
        end -= 1;
    }
    String::from_utf16_lossy(&value[..end])
}

/// A quoted value whose opening quote is read, unescaped (`\"` and `\\`),
/// and where it ends: past its closing quote, or at the end of a line cut
/// off before one (`readQuotedValue`).
fn read_quoted_value(text: &[u16], start: usize, quote: u16) -> (Vec<u16>, usize) {
    let backslash = u16::from(b'\\');
    let mut value = Vec::new();
    let mut index = start;
    while index < text.len() {
        let unit = text[index];
        if unit == backslash {
            if let Some(&next) = text.get(index + 1) {
                if next == quote || next == backslash {
                    value.push(next);
                    index += 2;
                    continue;
                }
            }
        }
        if unit == quote {
            return (value, index + 1);
        }
        value.push(unit);
        index += 1;
    }
    (value, index)
}

/// Trims JavaScript white space off UTF-16 text (`trim`).
fn trim_js_units(text: &[u16]) -> &[u16] {
    let start = text
        .iter()
        .position(|unit| !is_js_whitespace_unit(*unit))
        .unwrap_or(text.len());
    let end = text
        .iter()
        .rposition(|unit| !is_js_whitespace_unit(*unit))
        .map_or(start, |at| at + 1);
    &text[start..end]
}

/// A line's key=value pairs in the order they come, as Node's
/// `parseKeyValuePairs` reads them: pairs between runs of white space or
/// the pair delimiter, a key's first value, quoted values unescaped, at most
/// [`MAX_KEY_VALUE_PAIRS`]; none for a line too long, or delimiters that do
/// not validate ([`resolve_key_value_parser_options`]).
pub fn parse_key_value_pairs(
    text: &str,
    pair_delimiter: Option<&str>,
    kv_delimiter: Option<&str>,
) -> Vec<(String, String)> {
    let Ok((pair_delimiter, key_value_delimiter)) =
        resolve_key_value_parser_options(pair_delimiter, kv_delimiter)
    else {
        return Vec::new();
    };
    let input: Vec<u16> = text.encode_utf16().collect();
    let mut pairs: Vec<(String, String)> = Vec::new();
    if input.is_empty() || input.len() > MAX_KEY_VALUE_INPUT_LENGTH {
        return pairs;
    }
    let pair: Option<Vec<u16>> = pair_delimiter.map(|pair| pair.encode_utf16().collect());
    let key_value: Vec<u16> = key_value_delimiter.encode_utf16().collect();
    let length = input.len();
    let pair_delimiter_length_at = |at: usize| -> usize {
        match &pair {
            None => usize::from(
                input
                    .get(at)
                    .is_some_and(|unit| is_js_whitespace_unit(*unit)),
            ),
            Some(pair) if starts_with_at(&input, pair, at) => pair.len(),
            Some(_) => 0,
        }
    };
    let is_whitespace_at = |at: usize| {
        input
            .get(at)
            .is_some_and(|unit| is_js_whitespace_unit(*unit))
    };
    let quotes = [u16::from(b'"'), u16::from(b'\'')];

    let mut index = 0;
    while index < length && pairs.len() < MAX_KEY_VALUE_PAIRS {
        // Past separators, and with a delimiter the white space around it.
        loop {
            let delimiter_length = pair_delimiter_length_at(index);
            if delimiter_length > 0 {
                index += delimiter_length;
            } else if pair.is_some() && is_whitespace_at(index) {
                index += 1;
            } else {
                break;
            }
        }
        if index >= length {
            break;
        }

        // The key runs to the key-value delimiter, unless the token ends first.
        let key_start = index;
        let mut key_value_at = None;
        while index < length {
            if starts_with_at(&input, &key_value, index) {
                key_value_at = Some(index);
                break;
            }
            if pair_delimiter_length_at(index) > 0 {
                break;
            }
            index += 1;
        }
        // A token with no key-value delimiter: free text, skipped.
        let Some(key_value_at) = key_value_at else {
            continue;
        };
        let raw_key = &input[key_start..key_value_at];
        index = key_value_at + key_value.len();
        if pair.is_some() {
            while index < length && pair_delimiter_length_at(index) == 0 && is_whitespace_at(index)
            {
                index += 1;
            }
        }

        let value = match input.get(index) {
            Some(quote) if quotes.contains(quote) => {
                let (value, end) = read_quoted_value(&input, index + 1, *quote);
                index = end;
                // What is glued to the closing quote is not part of it.
                while index < length && pair_delimiter_length_at(index) == 0 {
                    index += 1;
                }
                value
            }
            _ => {
                let value_start = index;
                while index < length && pair_delimiter_length_at(index) == 0 {
                    index += 1;
                }
                let value = &input[value_start..index];
                if pair.is_some() {
                    trim_js_units(value).to_vec()
                } else {
                    value.to_vec()
                }
            }
        };

        let raw_key = if pair.is_some() {
            trim_js_units(raw_key)
        } else {
            raw_key
        };
        let Some(key) = to_key(raw_key) else {
            continue;
        };
        // A key's first value: a later one never replaces it.
        if pairs.iter().any(|(seen, _)| *seen == key) {
            continue;
        }
        pairs.push((key, cap_value(&value)));
    }
    pairs
}
