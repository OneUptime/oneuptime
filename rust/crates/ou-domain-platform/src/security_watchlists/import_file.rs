//! A file or a paste of watchlist values, read as Import Values and a read of a list's address
//! read it (`parseSecurityWatchlistImport` and its helpers of
//! `Types/SecurityEvent/SecurityWatchlist.ts`).
//!
//! One value a line. Without a header, the rest of a line after its first comma or tab is the
//! value's note; a CSV header names the columns (`value`, `note`, `expires`), and under one that
//! names when a value leaves the list - or more than a value and a note - each line is read column
//! by column. Empty lines and lines starting with `#` are skipped, a file Excel saved starts with
//! a byte order mark that is no part of a value, and a cell an export guarded against a
//! spreadsheet reading it as a formula (`'=...`) is read as it was written. Lines that are not
//! values of the list are left out, and say why; a value already read is counted, not repeated.

use crate::security_data_hooks::security_watchlist_item::{
    normalize_note_text, normalize_value_text, note_problem, value_key, value_problem,
};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use ou_security::log_parsers::js::js_trim;
use serde_json::Value;
use std::collections::HashSet;

/// The most an import holds, in JavaScript's characters (`SECURITY_WATCHLIST_IMPORT_MAX_CHARACTERS`).
pub const IMPORT_MAX_CHARACTERS: usize = 4 * 1024 * 1024;

/// The words of a line whose moment to leave the list is no date the import reads
/// (`importExpiryNotADate`).
pub const IMPORT_EXPIRY_NOT_A_DATE: &str =
    "Write when the value leaves the list as a date such as 2026-12-31, or leave it empty.";
/// The words of a line whose moment to leave the list has passed (`importExpiryPassed`).
pub const IMPORT_EXPIRY_PASSED: &str = "The date this value leaves the list has passed.";

/// A CSV header's first column (`HEADER_VALUE_NAMES`).
const HEADER_VALUE_NAMES: [&str; 2] = ["value", "values"];
/// The note's column (`HEADER_NOTE_NAMES`).
const HEADER_NOTE_NAMES: [&str; 2] = ["note", "notes"];
/// The column of when a value leaves the list (`HEADER_EXPIRES_NAMES`).
const HEADER_EXPIRES_NAMES: [&str; 5] =
    ["expires", "expires at", "expires_at", "expiresat", "expiry"];
/// What a spreadsheet reads a cell as a formula by (`FORMULA_START_CHARACTERS`).
const FORMULA_START_CHARACTERS: [char; 4] = ['=', '+', '-', '@'];
/// What an export puts in front of such a cell (`FORMULA_GUARD`).
const FORMULA_GUARD: char = '\'';
/// The byte order mark a file saved for Excel starts with.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// One value an import reads (`SecurityWatchlistImportValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportValue {
    /// The value, as stored.
    pub value: String,
    /// Its note, trimmed; empty for none.
    pub note: String,
    /// When it leaves the list; none: it stays until someone removes it.
    pub expires_at: Option<DateTime<Utc>>,
}

/// A line left out, and why (`SecurityWatchlistImportProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportProblem {
    /// 1-based, as an editor numbers lines.
    pub line: usize,
    /// The value as the line wrote it.
    pub value: String,
    /// Why it was left out.
    pub message: &'static str,
}

/// What an import read (`SecurityWatchlistImportResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportResult {
    /// The values, each once, in the order the file holds them.
    pub values: Vec<ImportValue>,
    /// The lines left out.
    pub problems: Vec<ImportProblem>,
    /// Lines that repeat a value an earlier line had, whatever the case.
    pub duplicates: usize,
}

/// Where a header puts the columns an import reads (`ImportLayout`): `columns` when the lines
/// are read column by column, else a value and, after it, the rest of the line as its note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    columns: bool,
    note_index: Option<usize>,
    expires_index: Option<usize>,
}

/// A line read as a value and the rest of it as its note (`LINE_LAYOUT`).
const LINE_LAYOUT: Layout = Layout {
    columns: false,
    note_index: Some(1),
    expires_index: None,
};

/// Whether a cell starts with the guard before a formula's first character, or before another
/// guard (`startsWithGuard`).
fn starts_with_guard(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next() == Some(FORMULA_GUARD)
        && chars.next().is_some_and(|second| {
            FORMULA_START_CHARACTERS.contains(&second) || second == FORMULA_GUARD
        })
}

/// A cell as it was before an export guarded it (`unguardSecurityWatchlistCsvCell`).
pub fn unguard_cell(text: &str) -> String {
    if starts_with_guard(text) {
        text[FORMULA_GUARD.len_utf8()..].to_string()
    } else {
        text.to_string()
    }
}

/// Every field of a line, CSV-style (`readSecurityWatchlistImportFields`): split at each comma
/// or tab outside double quotes; a quoted field drops its quotes and reads `""` as `"`.
pub fn read_fields(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut fields: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut index = 0;
    while let Some(&char) = chars.get(index) {
        if in_quotes {
            if char == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    current.push('"');
                    index += 2;
                    continue;
                }
                in_quotes = false;
                index += 1;
                continue;
            }
            current.push(char);
            index += 1;
            continue;
        }
        if char == '"' && js_trim(&current).is_empty() {
            current.clear();
            in_quotes = true;
            index += 1;
            continue;
        }
        if char == ',' || char == '\t' {
            fields.push(js_trim(&current).to_string());
            current.clear();
            index += 1;
            continue;
        }
        current.push(char);
        index += 1;
    }
    fields.push(js_trim(&current).to_string());
    fields
}

/// One line's value and, after its first comma or tab outside double quotes, its note
/// (`readSecurityWatchlistImportLine`): the note keeps its own commas, its quotes dropped as a
/// CSV's are.
pub fn read_line(line: &str) -> (String, String) {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut index = 0;
    let mut split_at: Option<usize> = None;
    while let Some(&(_, char)) = chars.get(index) {
        if in_quotes {
            if char == '"' {
                if chars.get(index + 1).map(|&(_, next)| next) == Some('"') {
                    current.push('"');
                    index += 2;
                    continue;
                }
                in_quotes = false;
                index += 1;
                continue;
            }
            current.push(char);
            index += 1;
            continue;
        }
        if char == '"' && js_trim(&current).is_empty() {
            current.clear();
            in_quotes = true;
            index += 1;
            continue;
        }
        if char == ',' || char == '\t' {
            index += 1;
            split_at = Some(chars.get(index).map_or(line.len(), |&(at, _)| at));
            break;
        }
        current.push(char);
        index += 1;
    }
    let Some(rest_at) = split_at else {
        return (js_trim(&current).to_string(), String::new());
    };
    let mut note = js_trim(&line[rest_at..]).to_string();
    if note.len() >= 2 && note.starts_with('"') && note.ends_with('"') {
        note = note[1..note.len() - 1].replace("\"\"", "\"");
    }
    (js_trim(&current).to_string(), js_trim(&note).to_string())
}

/// The layout a first line names, or `None` when it is a value rather than a header
/// (`readImportHeader`).
fn read_header(line: &str) -> Option<Layout> {
    let names: Vec<String> = read_fields(line)
        .iter()
        .map(|name| js_trim(name).to_lowercase())
        .collect();
    if !HEADER_VALUE_NAMES.contains(&names.first().map(String::as_str).unwrap_or_default()) {
        return None;
    }
    let find = |accepted: &[&str]| {
        names
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, name)| accepted.contains(&name.as_str()))
            .map(|(index, _)| index)
    };
    let note_index = find(&HEADER_NOTE_NAMES);
    let expires_index = find(&HEADER_EXPIRES_NAMES);
    if expires_index.is_none() && names.len() <= 2 {
        // value, or value and a note: as a line without a header reads.
        return Some(LINE_LAYOUT);
    }
    Some(Layout {
        columns: true,
        note_index,
        expires_index,
    })
}

/// One line as its layout reads it: the value, its note, and when it leaves the list as written
/// (`readImportLine`).
fn read_import_line(line: &str, layout: Layout) -> (String, String, String) {
    if !layout.columns {
        let (value, note) = read_line(line);
        return (unguard_cell(&value), unguard_cell(&note), String::new());
    }
    let fields = read_fields(line);
    let field = |index: Option<usize>| -> String {
        index
            .and_then(|index| fields.get(index))
            .cloned()
            .unwrap_or_default()
    };
    (
        unguard_cell(&field(Some(0))),
        layout
            .note_index
            .map(|index| unguard_cell(&field(Some(index))))
            .unwrap_or_default(),
        field(layout.expires_index),
    )
}

/// The ASCII digits of `text`, when it is nothing else.
fn digits(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A day as JavaScript's `Date` makes it from a year, a month and a day of 1 to 31: a day past
/// the month's last rolls over into the next month, as `new Date` does.
fn day_of(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    if !(1..=31).contains(&day) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, 1)?.checked_add_signed(Duration::days(i64::from(day) - 1))
}

/// `2026-12-31`: the day at its start in UTC, when it is a day as written - `2026-02-30` is not.
fn read_date_only(value: &str) -> Option<DateTime<Utc>> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year = digits(&value[0..4])?;
    let month = digits(&value[5..7])?;
    let day = digits(&value[8..10])?;
    let date = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc())
}

/// A date and time with its zone, as an export writes it: `2026-12-31T18:00:00.000Z`, the time
/// after a `T` or a space, its seconds and their fraction optional, the zone `Z` or an offset
/// (`DATE_TIME_REGEX`, then read as `new Date` reads it, to the millisecond).
fn read_date_time(value: &str) -> Option<DateTime<Utc>> {
    let upper = value.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    if bytes.len() < 17 || !upper.is_ascii() {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b' ')
        || bytes[13] != b':'
    {
        return None;
    }
    let year = i32::try_from(digits(&upper[0..4])?).ok()?;
    let month = digits(&upper[5..7])?;
    let day = digits(&upper[8..10])?;
    let hour = digits(&upper[11..13])?;
    let minute = digits(&upper[14..16])?;
    let mut rest = &upper[16..];
    let mut second = 0;
    let mut millis = 0;
    if let Some(after) = rest.strip_prefix(':') {
        second = digits(after.get(0..2)?)?;
        rest = &after[2..];
        if let Some(after) = rest.strip_prefix('.') {
            let fraction_length = after.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=9).contains(&fraction_length) {
                return None;
            }
            let fraction = &after[..fraction_length];
            let padded = format!("{fraction:0<3}");
            millis = digits(&padded[..3])?;
            rest = &after[fraction_length..];
        }
    }
    let offset_minutes: i64 = if rest == "Z" {
        0
    } else {
        let sign: i64 = match rest.as_bytes().first() {
            Some(b'+') => 1,
            Some(b'-') => -1,
            _ => return None,
        };
        let zone = &rest[1..];
        let (hours, minutes) = match zone.len() {
            5 if zone.as_bytes()[2] == b':' => (&zone[0..2], &zone[3..5]),
            4 => (&zone[0..2], &zone[2..4]),
            _ => return None,
        };
        let (hours, minutes) = (digits(hours)?, digits(minutes)?);
        if hours > 23 || minutes > 59 {
            return None;
        }
        sign * i64::from(hours * 60 + minutes)
    };
    if minute > 59 || second > 59 {
        return None;
    }
    // 24:00 is the end of the day: the start of the next.
    let (hour, next_day) = match hour {
        0..=23 => (hour, 0),
        24 if minute == 0 && second == 0 && millis == 0 => (0, 1),
        _ => return None,
    };
    let date = day_of(year, month, day)?.checked_add_signed(Duration::days(next_day))?;
    let local = date
        .and_hms_milli_opt(hour, minute, second, millis)?
        .and_utc();
    local.checked_sub_signed(Duration::minutes(offset_minutes))
}

/// Whether `value` is written as a date alone, `2026-12-31` (`DATE_ONLY_REGEX`).
fn is_date_only(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && [0..4, 5..7, 8..10]
            .into_iter()
            .all(|range| bytes[range].iter().all(u8::is_ascii_digit))
}

/// When an imported line's value leaves the list, as the file writes it: a date, or a date and
/// time with its zone (`readSecurityWatchlistImportExpiry`). Nothing else is read as a date - a
/// file's `12/31/2026` means one day in one country and another elsewhere.
pub fn read_import_expiry(text: &str) -> Option<DateTime<Utc>> {
    let value = js_trim(text);
    if is_date_only(value) {
        return read_date_only(value);
    }
    read_date_time(value)
}

/// When a line's value leaves the list, if it says, or why that is no moment the list takes
/// (`readImportExpiry`).
fn read_line_expiry(text: &str, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, &'static str> {
    if js_trim(text).is_empty() {
        return Ok(None);
    }
    match read_import_expiry(text) {
        None => Err(IMPORT_EXPIRY_NOT_A_DATE),
        Some(at) if at.timestamp_millis() <= now.timestamp_millis() => Err(IMPORT_EXPIRY_PASSED),
        Some(at) => Ok(Some(at)),
    }
}

/// `parseSecurityWatchlistImport`: the values of `text` a list of `entity_type` takes, read at
/// `now` (a value whose moment to leave has come is left out), with the lines left out and why.
pub fn parse_import(text: &str, entity_type: Option<&str>, now: DateTime<Utc>) -> ImportResult {
    let mut result = ImportResult::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut layout: Option<Layout> = None;
    // A file Excel saved as "CSV UTF-8" starts with a byte order mark.
    let text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
    for (index, raw_line) in text.split('\n').enumerate() {
        // A file written on Windows ends its lines with \r\n.
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = js_trim(line);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let layout = match layout {
            Some(layout) => layout,
            None => {
                // A CSV's header ("value", "value,note", "value,note,expires") is not a value.
                let header = read_header(trimmed);
                let chosen = header.unwrap_or(LINE_LAYOUT);
                layout = Some(chosen);
                if header.is_some() {
                    continue;
                }
                chosen
            }
        };
        let (written_value, note, expires) = read_import_line(trimmed, layout);
        let value = normalize_value_text(&written_value);
        let expiry = read_line_expiry(&expires, now);
        let problem = value_problem(Some(&Value::String(value.clone())), entity_type)
            .or_else(|| note_problem(Some(&Value::String(note.clone()))))
            .or_else(|| expiry.err());
        if let Some(message) = problem {
            result.problems.push(ImportProblem {
                line: index + 1,
                value: written_value,
                message,
            });
            continue;
        }
        let key = value_key(&value);
        if !seen.insert(key) {
            result.duplicates += 1;
            continue;
        }
        result.values.push(ImportValue {
            value,
            note: normalize_note_text(&note),
            expires_at: expiry.ok().flatten(),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_data_hooks::security_watchlist_item::messages as value_messages;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn values(result: &ImportResult) -> Vec<(&str, &str)> {
        result
            .values
            .iter()
            .map(|value| (value.value.as_str(), value.note.as_str()))
            .collect()
    }

    #[test]
    fn a_line_is_a_value_and_the_rest_of_it_its_note() {
        let parsed = parse_import(
            "\u{feff}alice, VIP, finance\r\n# a comment\n\n\"bob, jr\",\"says \"\"hi\"\"\"\ncarol\tnight shift\n",
            Some("User"),
            now(),
        );
        assert_eq!(
            values(&parsed),
            vec![
                ("alice", "VIP, finance"),
                ("bob, jr", "says \"hi\""),
                ("carol", "night shift"),
            ]
        );
        assert!(parsed.problems.is_empty());
    }

    #[test]
    fn a_header_names_the_columns_and_the_moment_a_value_leaves() {
        let parsed = parse_import(
            "Value,Owner,Expires,Note\n10.0.0.1,ops,2026-12-31,edge\n10.0.0.2,ops,2026-12-31T18:00:00.000Z,\n10.0.0.3,ops,12/31/2026,x\n10.0.0.4,ops,2026-01-01,y\n10.0.0.5,ops,2026-02-30,z\n",
            Some("IP Address"),
            now(),
        );
        assert_eq!(
            values(&parsed),
            vec![("10.0.0.1", "edge"), ("10.0.0.2", "")]
        );
        assert_eq!(
            parsed.values[0].expires_at,
            Utc.with_ymd_and_hms(2026, 12, 31, 0, 0, 0).single()
        );
        assert_eq!(
            parsed.values[1].expires_at,
            Utc.with_ymd_and_hms(2026, 12, 31, 18, 0, 0).single()
        );
        let problems: Vec<(usize, &str, &str)> = parsed
            .problems
            .iter()
            .map(|problem| (problem.line, problem.value.as_str(), problem.message))
            .collect();
        assert_eq!(
            problems,
            vec![
                (4, "10.0.0.3", IMPORT_EXPIRY_NOT_A_DATE),
                (5, "10.0.0.4", IMPORT_EXPIRY_PASSED),
                (6, "10.0.0.5", IMPORT_EXPIRY_NOT_A_DATE),
            ]
        );
    }

    #[test]
    fn a_value_header_with_a_note_reads_as_lines_do() {
        let parsed = parse_import("values,notes\nalice,a, b\n", Some("User"), now());
        assert_eq!(values(&parsed), vec![("alice", "a, b")]);
    }

    #[test]
    fn values_of_the_wrong_kind_repeats_and_guards() {
        let parsed = parse_import(
            "10.0.0.1\nnot an address\n10.0.0.1\n10.20.0.0/16\n'=10.0.0.9\n*\n10.**.0.7\n",
            Some("IP Address"),
            now(),
        );
        assert_eq!(
            values(&parsed),
            vec![("10.0.0.1", ""), ("10.20.0.0/16", ""), ("10.*.0.7", "")]
        );
        assert_eq!(parsed.duplicates, 1);
        let problems: Vec<(usize, &str)> = parsed
            .problems
            .iter()
            .map(|problem| (problem.line, problem.message))
            .collect();
        assert_eq!(
            problems,
            vec![
                (2, value_messages::NOT_AN_ADDRESS),
                (5, value_messages::NOT_AN_ADDRESS),
                (6, value_messages::LONE_WILDCARD),
            ]
        );
        // A guarded formula is read as written: an apostrophe before it is taken off.
        let parsed = parse_import("'=SUM(A1)\n''x\n'plain\n", Some("Other"), now());
        assert_eq!(
            values(&parsed),
            vec![("=SUM(A1)", ""), ("'x", ""), ("'plain", "")]
        );
    }

    #[test]
    fn dates_and_times_are_read_as_javascript_reads_them() {
        let at = |text: &str| read_import_expiry(text).map(|at| at.timestamp_millis());
        let utc = |y, mo, d, h, mi, s| {
            Utc.with_ymd_and_hms(y, mo, d, h, mi, s)
                .single()
                .map(|at| at.timestamp_millis())
        };
        assert_eq!(at("2026-12-31"), utc(2026, 12, 31, 0, 0, 0));
        assert_eq!(at(" 2026-12-31 "), utc(2026, 12, 31, 0, 0, 0));
        assert_eq!(at("2026-02-29"), None);
        assert_eq!(at("2026-12-31 18:00Z"), utc(2026, 12, 31, 18, 0, 0));
        assert_eq!(at("2026-12-31t18:00:00z"), utc(2026, 12, 31, 18, 0, 0));
        assert_eq!(at("2026-12-31T18:00:00+02:00"), utc(2026, 12, 31, 16, 0, 0));
        assert_eq!(at("2026-12-31T18:00:00-0130"), utc(2026, 12, 31, 19, 30, 0));
        assert_eq!(
            at("2026-12-31T18:00:00.123456789Z"),
            utc(2026, 12, 31, 18, 0, 0).map(|ms| ms + 123)
        );
        assert_eq!(at("2026-12-31T24:00:00Z"), utc(2027, 1, 1, 0, 0, 0));
        // A day past the month's last rolls over, as `new Date` rolls it.
        assert_eq!(at("2026-02-30T00:00:00Z"), utc(2026, 3, 2, 0, 0, 0));
        assert_eq!(at("2026-12-31T18:00:00"), None);
        assert_eq!(at("2026-12-31T18:60:00Z"), None);
        assert_eq!(at("2026-13-01"), None);
        assert_eq!(at("12/31/2026"), None);
        assert_eq!(at(""), None);
    }

    #[test]
    fn fields_split_outside_quotes() {
        assert_eq!(
            read_fields(r#" a ,"b, c" , "d ""e""" ,"#),
            vec!["a", "b, c", r#"d "e""#, ""]
        );
        assert_eq!(
            read_line("value only"),
            ("value only".to_string(), String::new())
        );
        assert_eq!(
            read_line("v,\"note, with comma\""),
            ("v".to_string(), "note, with comma".to_string())
        );
    }
}
