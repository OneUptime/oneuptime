//! JSON statement/credential masking and Redis command argument redaction.

use super::*;

// ---- JSON strings ----------------------------------------------------------------------------

pub(super) fn hex_value(unit: u16) -> Option<u32> {
    char::from_u32(u32::from(unit))?.to_digit(16)
}

/// `JSON.parse('"' + body + '"')`: the string's code units, `None` when it is not valid JSON.
pub(super) fn decode_json_string(body: &[u16]) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(body.len());
    let mut index = 0;
    while let Some(unit) = at(body, index) {
        match unit {
            BACKSLASH => {
                let decoded = match at(body, index + 1)? {
                    DQUOTE => DQUOTE,
                    BACKSLASH => BACKSLASH,
                    SLASH => SLASH,
                    0x62 => 0x08,
                    0x66 => 0x0C,
                    0x6E => LF,
                    0x72 => CR,
                    0x74 => TAB,
                    0x75 => {
                        let digits = body.get(index + 2..index + 6)?;
                        let mut value: u32 = 0;
                        for &digit in digits {
                            value = value * 16 + hex_value(digit)?;
                        }
                        out.push(u16::try_from(value).ok()?);
                        index += 6;
                        continue;
                    }
                    _ => return None,
                };
                out.push(decoded);
                index += 2;
            }
            DQUOTE | 0x00..=0x1F => return None,
            _ => {
                out.push(unit);
                index += 1;
            }
        }
    }
    Some(out)
}

pub(super) fn push_unicode_escape(out: &mut Vec<u16>, unit: u16) {
    push_str(out, &format!("\\u{unit:04x}"));
}

/// `JSON.stringify(text)` for a string: a lone surrogate is written as its escape.
pub(super) fn push_json_string(out: &mut Vec<u16>, text: &[u16]) {
    out.push(DQUOTE);
    let mut index = 0;
    while let Some(unit) = at(text, index) {
        match unit {
            DQUOTE => push_str(out, "\\\""),
            BACKSLASH => push_str(out, "\\\\"),
            0x08 => push_str(out, "\\b"),
            0x0C => push_str(out, "\\f"),
            LF => push_str(out, "\\n"),
            CR => push_str(out, "\\r"),
            TAB => push_str(out, "\\t"),
            0x00..=0x1F => push_unicode_escape(out, unit),
            0xD800..=0xDBFF => match at(text, index + 1) {
                Some(low @ 0xDC00..=0xDFFF) => {
                    out.push(unit);
                    out.push(low);
                    index += 2;
                    continue;
                }
                _ => push_unicode_escape(out, unit),
            },
            0xDC00..=0xDFFF => push_unicode_escape(out, unit),
            _ => out.push(unit),
        }
        index += 1;
    }
    out.push(DQUOTE);
}

pub(super) struct JsonStringScan {
    /// After the closing quote when closed; else where the scan stopped (a line break or the end).
    pub(super) end: usize,
    pub(super) closed: bool,
}

/// The JSON string opening at `start`: backslash escapes only, and never past a line break (JSON
/// strings hold none). When one does not close before the line ends, no later quote on that line
/// can close one either (every quote after it is escaped, and a scan from an escaped quote pairs
/// the backslashes after it the same way), so callers skip to the next line: the scans stay
/// linear on hostile text.
pub(super) fn scan_json_string(text: &[u16], start: usize) -> JsonStringScan {
    let mut index = start + 1;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            if index + 1 >= text.len() || at(text, index + 1) == Some(LF) {
                return JsonStringScan {
                    end: index + 1,
                    closed: false,
                };
            }
            index += 2;
            continue;
        }
        if unit == LF {
            return JsonStringScan {
                end: index,
                closed: false,
            };
        }
        if unit == DQUOTE {
            return JsonStringScan {
                end: index + 1,
                closed: true,
            };
        }
        index += 1;
    }
    JsonStringScan {
        end: text.len(),
        closed: false,
    }
}

pub(super) fn is_query_key(key: &[u16]) -> bool {
    QUERY_KEYS.contains(&lower_case(key).as_str())
}

/// JSON string values that hold statement text: under a query-like key, or starting like a
/// statement. Decoded, normalized and re-encoded in place; keys and every other string stay unit
/// for unit.
pub(super) fn mask_json_statement_strings(text: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut cursor = 0;
    let mut count = 0;
    let mut index = 0;
    // Where the last query-like key's colon ended, while its value may follow.
    let mut query_key_end: Option<usize> = None;

    while index < text.len() {
        let Some(quote) = find_unit(text, index, DQUOTE) else {
            break;
        };
        let scan = scan_json_string(text, quote);
        if !scan.closed {
            index = scan.end + 1;
            query_key_end = None;
            continue;
        }

        let body = part(text, quote + 1, scan.end - 1);
        let after = skip_js_space(text, scan.end);
        if at(text, after) == Some(COLON) {
            query_key_end = decode_json_string(body)
                .filter(|key| is_query_key(key))
                .map(|_| after + 1);
            index = after + 1;
            continue;
        }

        let is_query_value =
            query_key_end.is_some_and(|key_end| trim_end(part(text, key_end, quote)).is_empty());
        query_key_end = None;
        index = scan.end;

        let decoded = decode_json_string(body);
        let value: &[u16] = decoded.as_deref().unwrap_or(body);
        if !is_query_value && !looks_like_statement_units(value) {
            continue;
        }

        let (normalized, normalized_count) = normalize_units(value);
        if normalized_count == 0 {
            continue;
        }

        count += normalized_count;
        out.extend_from_slice(part(text, cursor, quote));
        if decoded.is_some() {
            push_json_string(&mut out, &normalized);
        } else {
            out.push(DQUOTE);
            for unit in normalized {
                if unit == BACKSLASH || unit == DQUOTE {
                    out.push(BACKSLASH);
                }
                out.push(unit);
            }
            out.push(DQUOTE);
        }
        cursor = scan.end;
    }

    out.extend_from_slice(part(text, cursor, text.len()));
    (out, count)
}

/// `(?:[^"\\\n]|\\.)*` from `from`.
pub(super) fn scan_json_body(text: &[u16], from: usize) -> usize {
    let mut index = from;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if unit == DQUOTE || unit == LF {
            break;
        }
        index += 1;
    }
    index
}

/// `\s*:\s*"` from `from`: where the string after it starts.
pub(super) fn after_colon_and_quote(text: &[u16], from: usize) -> Option<usize> {
    let colon = skip_js_space(text, from);
    if at(text, colon) != Some(COLON) {
        return None;
    }
    let quote = skip_js_space(text, colon + 1);
    (at(text, quote) == Some(DQUOTE)).then_some(quote + 1)
}

/// A match of `JSON_CREDENTIAL_SETTING_REGEX`: a setting's name and the property right after it.
pub(super) struct SettingMatch {
    pub(super) end: usize,
    pub(super) name_start: usize,
    pub(super) name_end: usize,
    pub(super) value_start: usize,
    pub(super) value_end: usize,
}

/// `JSON_CREDENTIAL_SETTING_REGEX` at `start`:
/// `"(?:name|variable_name|parameter|param|key|setting_name)"\s*:\s*"(name)"\s*,\s*"[A-Za-z_]+"
/// \s*:\s*"(value)"`, a name or value being `(?:[^"\\\n]|\\.)*` (`gi`). Each piece is read once:
/// none can give back what it took and still let the next one match.
pub(super) fn json_credential_setting_at(text: &[u16], start: usize) -> Option<SettingMatch> {
    if at(text, start) != Some(DQUOTE) {
        return None;
    }
    let key_end = JSON_SETTING_NAME_KEYS.iter().find_map(|key| {
        match_ci(text, start + 1, key).filter(|&end| at(text, end) == Some(DQUOTE))
    })?;
    let name_start = after_colon_and_quote(text, key_end + 1)?;
    let name_end = scan_json_body(text, name_start);
    if at(text, name_end) != Some(DQUOTE) {
        return None;
    }
    let comma = skip_js_space(text, name_end + 1);
    if at(text, comma) != Some(COMMA) {
        return None;
    }
    let key = skip_js_space(text, comma + 1);
    if at(text, key) != Some(DQUOTE) {
        return None;
    }
    let property_end = skip_while(text, key + 1, |unit| {
        is_ascii_letter(unit) || unit == UNDERSCORE
    });
    if property_end == key + 1 || at(text, property_end) != Some(DQUOTE) {
        return None;
    }
    let value_start = after_colon_and_quote(text, property_end + 1)?;
    let value_end = scan_json_body(text, value_start);
    if at(text, value_end) != Some(DQUOTE) {
        return None;
    }
    Some(SettingMatch {
        end: value_end + 1,
        name_start,
        name_end,
        value_start,
        value_end,
    })
}

pub(super) fn is_credential_setting_name(name: &[u16]) -> bool {
    CREDENTIAL_SETTING_NAME_PARTS
        .iter()
        .any(|needle| contains_ascii_ci(name, needle))
        || (name.len() >= 4 && contains_ascii_ci(part(name, name.len() - 4, name.len()), "auth"))
}

/// JavaScript's `text.replace(globalRegex, callback)`: every match `matcher` finds, searching
/// from the start and on after each match; `replace` writes what the match from `start` to `end`
/// becomes.
pub(super) fn replace_matches<M>(
    text: &[u16],
    matcher: impl Fn(&[u16], usize) -> Option<(usize, M)>,
    mut replace: impl FnMut(&mut Vec<u16>, usize, usize, M),
) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < text.len() {
        match matcher(text, index) {
            Some((end, found)) => {
                out.extend_from_slice(part(text, copied, index));
                replace(&mut out, index, end, found);
                copied = end;
                index = end.max(index + 1);
            }
            None => index += 1,
        }
    }
    out.extend_from_slice(part(text, copied, text.len()));
    out
}

/// A credential setting listed as a name/value object (`{"name": "requirepass", "value": ...}`
/// or pg_settings' `{"name": ..., "setting": ...}`): the property right after the name is masked,
/// whatever it is called.
pub(super) fn mask_json_credential_settings(text: &[u16]) -> (Vec<u16>, usize) {
    let mut count = 0;
    let masked = replace_matches(
        text,
        |text, start| json_credential_setting_at(text, start).map(|found| (found.end, found)),
        |out, start, end, found| {
            let name = part(text, found.name_start, found.name_end);
            let value = part(text, found.value_start, found.value_end);
            if !is_credential_setting_name(name) || value.is_empty() || is_placeholder(value) {
                out.extend_from_slice(part(text, start, end));
                return;
            }
            count += 1;
            out.extend_from_slice(part(text, start, found.value_start));
            push_str(out, DATABASE_REDACTED_MARKER);
            out.push(DQUOTE);
        },
    );
    (masked, count)
}

// ---- Redis commands --------------------------------------------------------------------------

/// `redisMaskedIndexes`: which arguments of a Redis command (`args[0]` is the command) are
/// secrets or data, as a flag per argument.
pub(super) fn redis_masked_arguments<S: AsRef<str>>(args: &[S]) -> Vec<bool> {
    let lower: Vec<String> = args.iter().map(|arg| arg.as_ref().to_lowercase()).collect();
    let word = |index: usize| lower.get(index).map_or("", String::as_str);
    let command = word(0);
    let mut masked = vec![false; args.len()];
    let mut mask = |index: usize| {
        if index > 0 {
            if let Some(flag) = masked.get_mut(index) {
                *flag = true;
            }
        }
    };

    if command == "auth" {
        (1..args.len()).for_each(&mut mask);
    } else if command == "hello" || command == "migrate" {
        for index in 1..args.len() {
            if word(index) == "auth" {
                mask(index + 1);
                // HELLO protover AUTH username password
                if command == "hello" {
                    mask(index + 2);
                }
            } else if word(index) == "auth2" {
                mask(index + 1);
                mask(index + 2);
            }
        }
    } else if command == "config" && word(1) == "set" {
        let mut index = 2;
        while index + 1 < args.len() {
            if REDIS_SECRET_PARAMETER_PARTS
                .iter()
                .any(|secret| word(index).contains(secret))
            {
                mask(index + 1);
            }
            index += 2;
        }
    } else if command == "acl" && word(1) == "setuser" {
        // A rule that sets or removes a password (>pw, <pw) or its hash (#h, !h).
        for (index, arg) in args.iter().enumerate().skip(3) {
            if arg.as_ref().starts_with(['<', '>', '#', '!']) {
                mask(index);
            }
        }
    } else if REDIS_DATA_WRITE_COMMANDS.contains(&command) {
        (2..args.len()).for_each(&mut mask);
    }

    // A credential setting followed by its value, wherever it sits (a CONFIG GET reply).
    for index in 0..args.len().saturating_sub(1) {
        if REDIS_CREDENTIAL_SETTINGS.contains(&word(index)) {
            mask(index + 1);
        }
    }

    masked
}

/// Node's `redactRedisCommandArguments`: a Redis command's arguments (`args[0]` is the command)
/// with its secret and data arguments replaced by the redaction marker, the same arguments the
/// output hook masks in a JSON array. For an executor that prints a command it read from the
/// server (SLOWLOG GET): masked before anything can cut the array short or encode it as a JSON
/// string inside a JSON document. Node read an argument that is not a string as
/// `String(arg ?? "")`; callers here hold strings already.
pub fn redact_redis_command_arguments(args: &[String]) -> Vec<String> {
    let masked = redis_masked_arguments(args);
    args.iter()
        .zip(masked)
        .map(|(word, masked)| {
            if masked && !is_placeholder(&units_of(word)) {
                DATABASE_REDACTED_MARKER.to_string()
            } else {
                word.clone()
            }
        })
        .collect()
}

/// `JSON_ARRAY_START_REGEX` (`/\[\s*"/g`) from `from`: where the next array of strings opens.
pub(super) fn find_array_start(text: &[u16], from: usize) -> Option<usize> {
    let mut start = from;
    while let Some(bracket) = find_unit(text, start, LBRACKET) {
        if at(text, skip_js_space(text, bracket + 1)) == Some(DQUOTE) {
            return Some(bracket);
        }
        start = bracket + 1;
    }
    None
}

pub(super) struct JsonArrayElement {
    /// Where the element's body (inside its quotes) starts and ends.
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) value: Vec<u16>,
}

/// JSON arrays of strings that are a Redis command (SLOWLOG entries, a CONFIG GET reply): secret
/// and data arguments are masked in place.
pub(super) fn mask_redis_command_arrays(text: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut cursor = 0;
    let mut count = 0;
    let mut next = find_array_start(text, 0);

    while let Some(bracket) = next {
        let mut elements: Vec<JsonArrayElement> = Vec::new();
        let mut index = bracket + 1;

        while index < text.len() {
            index = skip_js_space(text, index);
            if at(text, index) != Some(DQUOTE) {
                break;
            }
            let scan = scan_json_string(text, index);
            if !scan.closed {
                // Nothing later on this line can close a string: go on from the next line.
                index = scan.end + 1;
                break;
            }
            let body = part(text, index + 1, scan.end - 1);
            elements.push(JsonArrayElement {
                start: index + 1,
                end: scan.end - 1,
                value: decode_json_string(body).unwrap_or_else(|| body.to_vec()),
            });
            index = skip_js_space(text, scan.end);
            if at(text, index) != Some(COMMA) {
                break;
            }
            index += 1;
        }

        let values: Vec<String> = elements
            .iter()
            .map(|element| String::from_utf16_lossy(&element.value))
            .collect();
        let masked = redis_masked_arguments(&values);
        for (element, masked) in elements.iter().zip(masked) {
            if element.start >= cursor && masked && !is_placeholder(&element.value) {
                out.extend_from_slice(part(text, cursor, element.start));
                push_str(&mut out, DATABASE_REDACTED_MARKER);
                cursor = element.end;
                count += 1;
            }
        }

        next = find_array_start(text, index.max(bracket + 1));
    }

    out.extend_from_slice(part(text, cursor, text.len()));
    (out, count)
}
