//! Text, read as the records and fields it holds (Node's
//! `Server/Utils/DataSecurity/Content/TextReaders.ts`).
//!
//! A scan classifies structured data field by field, so the text of an object is first read into
//! fields: CSV and TSV by column, JSON and JSON lines by the path to each value, .env / .ini /
//! .properties / TOML by key, YAML by its keys' nesting. Markup is read as the text a person would
//! see, attribute values included for XML ([`markup_to_text`]).
//!
//! Everything here reads text of any length in time that grows with its length alone, and with no
//! regular expression over more than a short, bounded piece of it: loops and `indexOf` find lines,
//! cells, tags and strings. A scan reads the first bytes of an object, so every reader also accepts
//! text cut off anywhere: the record that was cut is dropped and the rest is kept.
//!
//! Text is held as JavaScript holds it, in UTF-16 code units, so every length and every cut is
//! Node's.

use crate::field_collector::{FieldCollector, FieldCollectorLimits};
use crate::field_value::{FieldValue, MAX_FIELD_VALUE_LENGTH};
use crate::js::{JsStr, JsString};
use crate::json::JsonValue;
use crate::markup::replace_html_markup;
use crate::regexp::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// The most records whose values are collected; the rest are only counted.
pub const MAX_RECORDS_COLLECTED: usize = 1_000;

/// The most columns of a delimited file read.
const MAX_COLUMNS: usize = 500;

/// The most characters of one key, header or path segment kept.
const MAX_KEY_LENGTH: usize = 256;

/// The most characters of text no format claims, kept to scan as text.
const MAX_LEFTOVER_TEXT_LENGTH: usize = 1024 * 1024;

/// How deep a JSON text cut short is walked.
const MAX_WALKED_DEPTH: usize = 12;

const LINE_FEED: u16 = 10;
const CARRIAGE_RETURN: u16 = 13;
const DOUBLE_QUOTE: u16 = 34;
const BACKSLASH: u16 = 92;

/// A cell that reads as a column's name: short, starting with a letter (`HEADER_CELL`).
static HEADER_CELL: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in(r"^[\p{L}_][\p{L}\p{N} _.()#/&+:-]{0,127}$", "u"));

/// A YAML mapping key, quoted or not (`YAML_KEY`).
static YAML_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::built_in(
        r#"^(?:"[^"]{1,256}"|'[^']{1,256}'|[^\s:#'"][^:#]{0,255})$"#,
        "",
    )
});

/// What a reader made of a text.
#[derive(Debug, Clone, Default)]
pub struct StructuredRead {
    /// The fields and their values.
    pub collector: FieldCollector,
    /// How many records the text holds, counted past the ones collected.
    pub records: usize,
    /// Lines no structure claimed, to be scanned as text.
    pub leftover_text: JsString,
    /// Whether the text read as this format at all.
    pub is_structured: bool,
}

fn new_collector() -> FieldCollector {
    FieldCollector::new(FieldCollectorLimits {
        max_value_length: MAX_FIELD_VALUE_LENGTH,
        ..FieldCollectorLimits::default()
    })
}

fn empty_read() -> StructuredRead {
    StructuredRead {
        collector: new_collector(),
        ..StructuredRead::default()
    }
}

/// Calls `visit` with every line of the text, without its line ending, and its number from 0,
/// until it returns false (`forEachLine`).
pub fn for_each_line<'a>(text: JsStr<'a>, mut visit: impl FnMut(JsStr<'a>, usize) -> bool) {
    let mut start = 0;
    let mut index = 0;
    while start <= text.len() {
        let end = text.index_of_unit(LINE_FEED, start).unwrap_or(text.len());
        let line_end = if end > start && text.at(end - 1) == Some(CARRIAGE_RETURN) {
            end - 1
        } else {
            end
        };
        if start == text.len() && end == text.len() {
            break;
        }
        if !visit(text.slice(start, line_end), index) {
            return;
        }
        index += 1;
        start = end + 1;
    }
}

/// The text without its last line, when that line may have been cut short
/// (`withoutCutLastLine`).
pub fn without_cut_last_line(text: JsStr<'_>, is_truncated: bool) -> JsStr<'_> {
    if !is_truncated {
        return text;
    }
    match text.last_index_of("\n") {
        Some(last_line_feed) => text.slice_to(last_line_feed),
        None => JsStr::default(),
    }
}

fn bounded_key(value: JsStr<'_>) -> JsString {
    JsString::from(value.trim().slice_to(MAX_KEY_LENGTH))
}

/// Keeps a line no structure claimed, and says how much of the leftover it took.
fn append_leftover(leftover: &mut Vec<JsString>, line: JsStr<'_>) -> usize {
    leftover.push(JsString::from(line));
    line.len() + 1
}

fn joined(parts: &[JsString], separator: &str) -> JsString {
    let mut all = JsString::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            all.push_str(separator);
        }
        all.push(part.as_js());
    }
    all
}

fn text_value(text: JsStr<'_>) -> FieldValue {
    FieldValue::Text(JsString::from(text))
}

// DELIMITED TEXT: CSV, TSV.

/// The rows of a delimited text (`DelimitedRows`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DelimitedRows {
    /// The first rows, their cells as they read.
    pub rows: Vec<Vec<JsString>>,
    /// How many rows it holds.
    pub total_rows: usize,
    /// The text ended inside a quoted cell: its last row was cut.
    pub ended_inside_quotes: bool,
}

/// The cell and row being read.
struct DelimitedReader<'a> {
    text: JsStr<'a>,
    max_rows: usize,
    found: DelimitedRows,
    row: Vec<JsString>,
    cells_in_row: usize,
    cell_start: usize,
    after_quote: bool,
    /// The pieces of a quoted cell, joined, and how many there were.
    pieces: JsString,
    piece_count: usize,
    row_has_content: bool,
}

impl DelimitedReader<'_> {
    /// Whether the cell being read is kept, or only counted.
    fn keeps(&self) -> bool {
        self.found.rows.len() < self.max_rows && self.cells_in_row < MAX_COLUMNS
    }

    fn add_piece(&mut self, piece: JsStr<'_>) {
        if self.pieces.as_js().len() < MAX_FIELD_VALUE_LENGTH {
            self.pieces.push(piece);
            self.piece_count += 1;
        }
    }

    fn end_cell(&mut self, end: usize) {
        let was_quoted = self.piece_count > 0 || self.after_quote;
        let unquoted_end =
            if end > self.cell_start && self.text.at(end - 1) == Some(CARRIAGE_RETURN) {
                end - 1
            } else {
                end
            };
        if was_quoted || unquoted_end > self.cell_start {
            self.row_has_content = true;
        }
        if self.keeps() {
            let value = if was_quoted {
                std::mem::take(&mut self.pieces)
            } else {
                JsString::from(self.text.slice(
                    self.cell_start,
                    unquoted_end.min(self.cell_start + MAX_FIELD_VALUE_LENGTH),
                ))
            };
            self.row.push(JsString::from(
                value.as_js().slice_to(MAX_FIELD_VALUE_LENGTH),
            ));
        }
        self.cells_in_row += 1;
        self.pieces = JsString::new();
        self.piece_count = 0;
        self.after_quote = false;
    }

    fn end_row(&mut self) {
        let row = std::mem::take(&mut self.row);
        if self.row_has_content || self.cells_in_row > 1 {
            self.found.total_rows += 1;
            if self.found.rows.len() < self.max_rows {
                self.found.rows.push(row);
            }
        }
        self.cells_in_row = 0;
        self.row_has_content = false;
    }
}

/// The rows of a delimited text (`parseDelimitedRows`). A cell may be quoted, hold the delimiter,
/// quotes (`""` inside quotes) and line breaks. Rows past `max_rows` are parsed only to be counted,
/// and only the first [`MAX_FIELD_VALUE_LENGTH`] characters of a cell are kept.
pub fn parse_delimited_rows(text: JsStr<'_>, delimiter: u16, max_rows: usize) -> DelimitedRows {
    let mut reader = DelimitedReader {
        text,
        max_rows,
        found: DelimitedRows::default(),
        row: Vec::new(),
        cells_in_row: 0,
        cell_start: 0,
        after_quote: false,
        pieces: JsString::new(),
        piece_count: 0,
        row_has_content: false,
    };
    let mut is_quoted = false;
    let mut piece_start = 0;
    let mut index = 0;
    while index < text.len() {
        let code = text.at(index);
        if is_quoted {
            if code != Some(DOUBLE_QUOTE) {
                index += 1;
                continue;
            }
            if text.at(index + 1) == Some(DOUBLE_QUOTE) {
                // An escaped quote: keep one.
                if reader.keeps() {
                    reader.add_piece(text.slice(piece_start, index + 1));
                }
                index += 1;
                piece_start = index + 1;
                index += 1;
                continue;
            }
            if reader.keeps() {
                reader.add_piece(text.slice(piece_start, index));
            }
            is_quoted = false;
            reader.after_quote = true;
            index += 1;
            continue;
        }
        if code == Some(delimiter) {
            reader.end_cell(index);
            reader.cell_start = index + 1;
        } else if code == Some(LINE_FEED) {
            reader.end_cell(index);
            reader.end_row();
            reader.cell_start = index + 1;
        } else if code == Some(DOUBLE_QUOTE) && index == reader.cell_start && !reader.after_quote {
            is_quoted = true;
            piece_start = index + 1;
            reader.row_has_content = true;
        }
        index += 1;
    }
    reader.found.ended_inside_quotes = is_quoted;
    // The last row, when the text does not end with a line break.
    if !is_quoted && (reader.cell_start < text.len() || reader.cells_in_row > 0) {
        reader.end_cell(text.len());
        reader.end_row();
    }
    reader.found
}

/// Whether a row reads as column names: short names that start with a letter, no two alike (an
/// index column's empty name aside), none of them a value the scan would report
/// (`looksLikeHeaderRow`).
pub fn looks_like_header_row(cells: &[JsString], is_sensitive: impl Fn(JsStr<'_>) -> bool) -> bool {
    let mut seen: HashSet<JsString> = HashSet::new();
    let mut named = 0;
    for (index, cell) in cells.iter().enumerate() {
        let cell = cell.as_js().trim();
        if cell.is_empty() {
            if index == 0 {
                continue;
            }
            return false;
        }
        let lower = cell.to_lower_case();
        if !HEADER_CELL.is_match(cell) || seen.contains(&lower) {
            return false;
        }
        seen.insert(lower);
        named += 1;
    }
    named > 0 && !is_sensitive(joined(cells, " ").as_js())
}

/// A CSV or TSV text, read by column (`readDelimited`): a first row of names names the columns,
/// and they are `column1`, `column2` ... without one.
pub fn read_delimited(
    text: JsStr<'_>,
    delimiter: u16,
    is_truncated: bool,
    is_sensitive: impl Fn(JsStr<'_>) -> bool,
) -> StructuredRead {
    let parsed = parse_delimited_rows(text, delimiter, MAX_RECORDS_COLLECTED + 1);
    let mut rows = parsed.rows;
    let mut total_rows = parsed.total_rows;
    // A cut object's last row is cut too, and is not read. One cut inside a quoted cell was never
    // ended, so it is not among the rows at all.
    if is_truncated && !parsed.ended_inside_quotes && total_rows > 1 {
        if rows.len() == total_rows {
            rows.pop();
        }
        total_rows -= 1;
    }
    let Some(first) = rows.first() else {
        return empty_read();
    };
    let has_header = rows.len() > 1 && looks_like_header_row(first, is_sensitive);
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let names: Vec<JsString> = (0..width)
        .map(|column| {
            let header = if has_header {
                first
                    .get(column)
                    .map(|cell| bounded_key(cell.as_js()))
                    .unwrap_or_default()
            } else {
                JsString::new()
            };
            if header.as_js().is_empty() {
                JsString::from(format!("column{}", column + 1))
            } else {
                header
            }
        })
        .collect();
    // A file that is one row and one column is not a table.
    if width <= 1 && !has_header && total_rows <= 1 {
        return empty_read();
    }
    let mut collector = new_collector();
    for row in rows.iter().skip(usize::from(has_header)) {
        for (name, cell) in names.iter().zip(row) {
            collector.add_value(name, FieldValue::Text(cell.clone()));
        }
    }
    StructuredRead {
        collector,
        records: total_rows.saturating_sub(usize::from(has_header)),
        leftover_text: JsString::new(),
        is_structured: true,
    }
}

// JSON.

/// The records of a whole document, when it is an array or holds one (`addJsonDocument`).
fn add_json_document(value: &JsonValue, collector: &mut FieldCollector) -> usize {
    match value {
        JsonValue::Array(items) => {
            for item in items.iter().take(MAX_RECORDS_COLLECTED) {
                collector.add_record(item, "");
            }
            items.len()
        }
        JsonValue::Object(entries) => {
            collector.add_record(value, "");
            let mut largest = 1;
            for (_, child) in entries {
                if let JsonValue::Array(items) = child {
                    let holds_records = items
                        .iter()
                        .any(|item| matches!(item, JsonValue::Array(_) | JsonValue::Object(_)));
                    if items.len() > largest && holds_records {
                        largest = items.len();
                    }
                }
            }
            largest
        }
        _ => {
            collector.add_record(value, "");
            1
        }
    }
}

/// `parseInt(text, radix)` for a radix of 10 or 16: none for NaN.
pub(crate) fn parse_int(text: JsStr<'_>, radix: u32) -> Option<f64> {
    let units = text.trim_start().units();
    let (negative, rest) = match units.first() {
        Some(0x2d) => (true, &units[1..]),
        Some(0x2b) => (false, &units[1..]),
        _ => (false, units),
    };
    let rest = match rest {
        [0x30, 0x78 | 0x58, after @ ..] if radix == 16 => after,
        _ => rest,
    };
    let digits: Vec<u32> = rest
        .iter()
        .map_while(|unit| char::from_u32(u32::from(*unit))?.to_digit(radix))
        .collect();
    if digits.is_empty() {
        return None;
    }
    let value = digits.iter().fold(0.0f64, |value, digit| {
        value * f64::from(radix) + f64::from(*digit)
    });
    Some(if negative { -value } else { value })
}

/// `String.fromCharCode(code)`: the code unit a number stands for, modulo 2^16.
fn char_code_of(code: f64) -> u16 {
    // ToUint16: the integer part, modulo 2^16, of a finite number.
    let whole = code.trunc().rem_euclid(65_536.0);
    // Exact: a whole number below 2^16.
    whole as u16
}

/// A JSON string's text between its quotes, its escapes read (`decodeJsonString`). Read loosely,
/// as a text cut short may hold anything: `\u` takes the next four characters as `parseInt`
/// reads them, and any other escape is the character after the backslash.
fn decode_json_string(raw: JsStr<'_>) -> JsString {
    if raw.index_of_unit(BACKSLASH, 0).is_none() {
        return JsString::from(raw);
    }
    let mut decoded = JsString::with_capacity(raw.len());
    let mut start = 0;
    let mut index = 0;
    while index < raw.len() {
        if raw.at(index) != Some(BACKSLASH) {
            index += 1;
            continue;
        }
        decoded.push(raw.slice(start, index));
        match raw.at(index + 1) {
            Some(0x75) => {
                if let Some(code) = parse_int(raw.slice(index + 2, index + 6), 16) {
                    decoded.push_unit(char_code_of(code));
                }
                index += 5;
            }
            next => {
                match next {
                    Some(0x6e) => decoded.push_unit(0x0a),
                    Some(0x74) => decoded.push_unit(0x09),
                    Some(0x72) => decoded.push_unit(0x0d),
                    Some(0x62) => decoded.push_unit(0x08),
                    Some(0x66) => decoded.push_unit(0x0c),
                    Some(unit) => decoded.push_unit(unit),
                    None => {}
                }
                index += 1;
            }
        }
        start = index + 1;
        index += 1;
    }
    decoded.push(raw.slice_from(start.min(raw.len())));
    decoded
}

/// Where a JSON string that opens at `open` closes, or none when it never does.
fn find_json_string_end(text: JsStr<'_>, open: usize) -> Option<usize> {
    let mut index = open + 1;
    while index < text.len() {
        match text.at(index) {
            Some(BACKSLASH) => index += 1,
            Some(DOUBLE_QUOTE) => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

fn is_json_number_character(code: u16) -> bool {
    matches!(code, 0x30..=0x39 | 0x2d | 0x2b | 0x2e | 0x65 | 0x45)
}

/// An object or array a walk is inside (`JsonFrame`).
struct JsonFrame {
    is_array: bool,
    path: JsString,
    key: JsString,
    expecting_key: bool,
}

/// What [`walk_json_prefix`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonWalk {
    /// How many records it saw.
    pub records: usize,
    /// Whether the root value ended.
    pub reached_end: bool,
}

/// Every value of a JSON text that may be cut short, with its path (`walkJsonPrefix`): the
/// elements of a top-level array are records, as are the objects of an array under the top-level
/// object. A string is given decoded, a number as the text it is written with, and `true`,
/// `false` and `null` as themselves.
pub fn walk_json_prefix(
    text: JsStr<'_>,
    mut on_value: impl FnMut(JsString, FieldValue),
    max_depth: usize,
) -> JsonWalk {
    let mut stack: Vec<JsonFrame> = Vec::new();
    let mut excess_depth: usize = 0;
    let mut records = 0;
    let mut index = 0;
    let mut root_is_array = false;
    let mut saw_root = false;

    let value_path = |stack: &[JsonFrame]| -> JsString {
        let Some(top) = stack.last() else {
            return JsString::new();
        };
        if top.is_array {
            // The top-level array's elements are records: their paths start fresh.
            if stack.len() == 1 {
                return JsString::new();
            }
            let mut path = top.path.clone();
            path.push_str("[]");
            return path;
        }
        if top.path.as_js().is_empty() {
            return top.key.clone();
        }
        let mut path = top.path.clone();
        path.push_str(".");
        path.push(top.key.as_js());
        path
    };
    let start_value =
        |stack: &[JsonFrame], saw_root: &mut bool, records: &mut usize, root_is_array: bool| {
            if !*saw_root {
                *saw_root = true;
                return;
            }
            let top_is_array = stack.last().is_some_and(|top| top.is_array);
            if top_is_array
                && ((stack.len() == 1 && root_is_array) || (stack.len() == 2 && !root_is_array))
            {
                *records += 1;
            }
        };

    while index < text.len() {
        let code = text.at(index).unwrap_or_default();
        if matches!(code, 32 | 9 | LINE_FEED | 13) {
            index += 1;
            continue;
        }
        if code == 123 || code == 91 {
            // { or [ — stop pushing frames and cloning paths once max_depth is reached.
            if excess_depth > 0 || stack.len() >= max_depth {
                excess_depth += 1;
                index += 1;
                continue;
            }
            let path = value_path(&stack);
            if stack.is_empty() {
                root_is_array = code == 91;
            }
            start_value(&stack, &mut saw_root, &mut records, root_is_array);
            stack.push(JsonFrame {
                is_array: code == 91,
                path,
                key: JsString::new(),
                expecting_key: code == 123,
            });
            index += 1;
            continue;
        }
        if code == 125 || code == 93 {
            // } or ]
            if excess_depth > 0 {
                excess_depth -= 1;
                index += 1;
                continue;
            }
            stack.pop();
            index += 1;
            if stack.is_empty() {
                return JsonWalk {
                    records: records.max(1),
                    reached_end: true,
                };
            }
            continue;
        }
        if code == 44 {
            // ,
            if excess_depth == 0 {
                if let Some(top) = stack.last_mut().filter(|top| !top.is_array) {
                    top.expecting_key = true;
                }
            }
            index += 1;
            continue;
        }
        if code == 58 {
            // :
            if excess_depth == 0 {
                if let Some(top) = stack.last_mut().filter(|top| !top.is_array) {
                    top.expecting_key = false;
                }
            }
            index += 1;
            continue;
        }
        // A scalar, or the end of what is JSON.
        let (value, next) = if code == DOUBLE_QUOTE {
            let Some(end) = find_json_string_end(text, index) else {
                // Cut inside a string: what it held is not whole, and is not read.
                break;
            };
            if excess_depth > 0 {
                index = end + 1;
                continue;
            }
            let raw = text.slice(index + 1, end.min(index + 1 + MAX_FIELD_VALUE_LENGTH));
            let value = decode_json_string(raw);
            if let Some(top) = stack
                .last_mut()
                .filter(|top| !top.is_array && top.expecting_key)
            {
                top.key = bounded_key(value.as_js());
                index = end + 1;
                continue;
            }
            (FieldValue::Text(value), end + 1)
        } else if is_json_number_character(code) {
            let mut end = index;
            while text.at(end).is_some_and(is_json_number_character) {
                end += 1;
            }
            if end >= text.len() {
                // A number at the very end may have been cut.
                break;
            }
            if excess_depth > 0 {
                index = end;
                continue;
            }
            (text_value(text.slice(index, end.min(index + 64))), end)
        } else if text.starts_with_at("true", index) {
            (FieldValue::Bool(true), index + 4)
        } else if text.starts_with_at("false", index) {
            (FieldValue::Bool(false), index + 5)
        } else if text.starts_with_at("null", index) {
            (FieldValue::Null, index + 4)
        } else {
            // Not JSON from here on.
            break;
        };
        if excess_depth > 0 {
            index = next;
            continue;
        }
        // A value in a key's place is no value.
        let in_key_place = stack
            .last()
            .is_some_and(|top| !top.is_array && top.expecting_key);
        if !in_key_place {
            start_value(&stack, &mut saw_root, &mut records, root_is_array);
            if stack.len() <= max_depth {
                let path = value_path(&stack);
                let path = if path.as_js().is_empty() {
                    JsString::from("value")
                } else {
                    path
                };
                on_value(path, value);
            }
        }
        index = next;
    }
    JsonWalk {
        records: records.max(usize::from(saw_root)),
        reached_end: false,
    }
}

/// A JSON text (`readJson`): parsed whole, or - most often cut short by a scan that read only its
/// first bytes - walked as far as it goes. `whole_only`: for text that merely starts like JSON,
/// only whole JSON or JSON lines.
pub fn read_json(text: JsStr<'_>, is_truncated: bool, whole_only: bool) -> StructuredRead {
    let mut collector = new_collector();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return empty_read();
    }
    if let Some(value) = JsonValue::parse(trimmed) {
        let records = add_json_document(&value, &mut collector);
        return StructuredRead {
            collector,
            records,
            leftover_text: JsString::new(),
            is_structured: true,
        };
    }
    // Cut short, or not one document.
    if looks_like_json_lines(trimmed) {
        return read_json_lines(text, is_truncated);
    }
    let first = trimmed.at(0);
    if whole_only || (first != Some(123) && first != Some(91)) {
        return empty_read();
    }
    let walked = walk_json_prefix(
        trimmed,
        |path, value| collector.add_value(&path, value),
        MAX_WALKED_DEPTH,
    );
    let is_structured = !collector.fields().is_empty();
    StructuredRead {
        collector,
        records: walked.records,
        leftover_text: JsString::new(),
        is_structured,
    }
}

/// Whether text is one JSON value a line: two or more lines, each one whole
/// (`looksLikeJsonLines`).
pub fn looks_like_json_lines(text: JsStr<'_>) -> bool {
    let mut parsed = 0;
    let mut failed = false;
    for_each_line(text, |line, _| {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return true;
        }
        let first = trimmed.at(0);
        if first != Some(123) && first != Some(91) {
            failed = true;
            return false;
        }
        if JsonValue::parse(trimmed).is_none() {
            failed = parsed == 0;
            return false;
        }
        parsed += 1;
        parsed < 2
    });
    !failed && parsed >= 2
}

/// JSON lines (`readJsonLines`): each line a record; a line that is no JSON is kept as text.
pub fn read_json_lines(text: JsStr<'_>, is_truncated: bool) -> StructuredRead {
    let mut collector = new_collector();
    let text = without_cut_last_line(text, is_truncated);
    let mut records = 0;
    let mut parsed = 0;
    let mut leftover = Vec::new();
    let mut leftover_length = 0;
    for_each_line(text, |line, _| {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return true;
        }
        records += 1;
        if parsed >= MAX_RECORDS_COLLECTED {
            return true;
        }
        match JsonValue::parse(trimmed) {
            Some(value) => {
                collector.add_record(&value, "");
                parsed += 1;
            }
            None => {
                if leftover_length < MAX_LEFTOVER_TEXT_LENGTH {
                    leftover_length += append_leftover(&mut leftover, line);
                }
            }
        }
        true
    });
    StructuredRead {
        collector,
        records,
        leftover_text: joined(&leftover, "\n"),
        is_structured: parsed > 0,
    }
}

// KEY-VALUE FILES: .env, .ini, .cfg, .conf, .properties, TOML.

/// A value without the quotes around it.
fn unquote(value: JsStr<'_>) -> JsStr<'_> {
    if value.len() >= 2 {
        let first = value.at(0);
        let is_quote = first == Some(0x22) || first == Some(0x27);
        if is_quote && first == value.last() {
            return value.slice(1, value.len() - 1);
        }
    }
    value
}

/// A value without a comment after it: `secret # the old one` (`withoutTrailingComment`).
fn without_trailing_comment(value: JsStr<'_>) -> JsStr<'_> {
    let first = value.at(0);
    if let Some(quote @ (0x22 | 0x27)) = first {
        return match value.index_of_unit(quote, 1) {
            Some(close) if close > 0 => value.slice_to(close + 1),
            _ => value,
        };
    }
    for marker in [" #", "\t#", " ;", "\t;"] {
        if let Some(at) = value.index_of(marker, 0) {
            return value.slice_to(at).trim_end();
        }
    }
    value
}

/// A key of a key-value line: no spaces, nothing a sentence would have (`KEY_VALUE_KEY`).
fn is_key_value_key(key: JsStr<'_>) -> bool {
    (1..=256).contains(&key.len())
        && key.units().iter().all(|unit| {
            matches!(unit, 0x41..=0x5a | 0x61..=0x7a | 0x30..=0x39)
                || matches!(unit, 0x5f | 0x2e | 0x2d | 0x5b | 0x5d | 0x24 | 0x40 | 0x2f)
        })
}

/// An ini or TOML section's name: its header without the brackets around it, `[section]` or
/// `[[table]]` (`SECTION_BRACKETS`).
fn section_name(header: JsStr<'_>) -> JsStr<'_> {
    let leading = header
        .units()
        .iter()
        .take(2)
        .take_while(|unit| **unit == 0x5b)
        .count();
    let rest = header.slice_from(leading);
    let trailing = rest
        .units()
        .iter()
        .rev()
        .take(2)
        .take_while(|unit| **unit == 0x5d)
        .count();
    rest.without_last(trailing)
}

/// A key-value file (`readKeyValue`): `KEY=value`, `key: value` and `key = "value"`, under
/// `[section]` headers; an `export ` before a key, comments (#, ;, !, //) and quotes are read as a
/// shell or an ini parser would. A line that is not a key and a value is kept as text, so nothing
/// in the file goes unread.
pub fn read_key_value(text: JsStr<'_>, is_truncated: bool) -> StructuredRead {
    let mut collector = new_collector();
    let text = without_cut_last_line(text, is_truncated);
    let mut leftover = Vec::new();
    let mut leftover_length = 0;
    let mut section = JsString::new();
    let mut pairs = 0;
    for_each_line(text, |line, _| {
        let mut trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("#")
            || trimmed.starts_with(";")
            || trimmed.starts_with("!")
            || trimmed.starts_with("//")
        {
            return true;
        }
        if trimmed.starts_with("[") && trimmed.ends_with("]") {
            section = bounded_key(section_name(trimmed));
            return true;
        }
        if trimmed.starts_with("export ") {
            trimmed = trimmed.slice_from(7).trim_start();
        }
        let separator = match (trimmed.index_of("=", 0), trimmed.index_of(":", 0)) {
            (None, colon) => colon,
            (equals, None) => equals,
            (Some(equals), Some(colon)) => Some(equals.min(colon)),
        };
        let key = match separator {
            Some(separator) if separator > 0 => trimmed.slice_to(separator).trim(),
            _ => JsStr::default(),
        };
        let Some(separator) = separator.filter(|_| !key.is_empty() && is_key_value_key(key)) else {
            if leftover_length < MAX_LEFTOVER_TEXT_LENGTH {
                leftover_length += append_leftover(&mut leftover, line);
            }
            return true;
        };
        let value = unquote(without_trailing_comment(
            trimmed.slice_from(separator + 1).trim(),
        ));
        let mut path = section.clone();
        if !path.as_js().is_empty() {
            path.push_str(".");
        }
        path.push(key);
        collector.add_value(&path, text_value(value));
        pairs += 1;
        true
    });
    StructuredRead {
        collector,
        records: usize::from(pairs > 0),
        leftover_text: joined(&leftover, "\n"),
        is_structured: pairs > 0,
    }
}

// YAML, READ AS KEY: VALUE LINES.

/// A mapping or a list item a line is inside (`YamlFrame`).
struct YamlFrame {
    indent: usize,
    path: JsString,
    is_list_item: bool,
}

/// A block scalar being read (`|` or `>`): its lines are one value.
struct YamlBlock {
    path: JsString,
    indent: usize,
    lines: Vec<JsString>,
}

fn count_indent(line: JsStr<'_>) -> usize {
    line.units().iter().take_while(|unit| **unit == 32).count()
}

fn clean_yaml_scalar(value: JsStr<'_>) -> JsStr<'_> {
    let mut cleaned = without_trailing_comment(value.trim());
    // An anchor or a tag before the value: &default, !!str.
    while cleaned.starts_with("&") || cleaned.starts_with("!") {
        let Some(space) = cleaned.index_of(" ", 0) else {
            return JsStr::default();
        };
        cleaned = cleaned.slice_from(space + 1).trim_start();
    }
    unquote(cleaned)
}

/// Maximum YAML indentation frames kept on the reader stack.
const MAX_YAML_DEPTH: usize = 32;
/// Maximum UTF-16 length of a joined YAML path to prevent quadratic path-cloning OOM.
const MAX_YAML_PATH_LENGTH: usize = 1024;

fn join_path(parent: &JsString, key: JsStr<'_>) -> JsString {
    if parent.as_js().is_empty() {
        return JsString::from(key.slice_to(key.len().min(MAX_YAML_PATH_LENGTH)));
    }
    if parent.as_js().len() >= MAX_YAML_PATH_LENGTH {
        return parent.clone();
    }
    let mut path = parent.clone();
    path.push_str(".");
    let remaining = MAX_YAML_PATH_LENGTH.saturating_sub(path.as_js().len());
    path.push(key.slice_to(key.len().min(remaining)));
    path
}

/// The YAML reader's state between lines.
struct YamlReader {
    collector: FieldCollector,
    stack: Vec<YamlFrame>,
    pairs: usize,
    block: Option<YamlBlock>,
}

impl YamlReader {
    fn flush_block(&mut self) {
        if let Some(block) = self.block.take() {
            if !block.lines.is_empty() {
                self.collector
                    .add_value(&block.path, FieldValue::Text(joined(&block.lines, "\n")));
            }
        }
    }

    /// The path a line at this indent is under, leaving the frames it is not inside.
    fn parent_path(&mut self, indent: usize, for_list_item: bool) -> JsString {
        while let Some(top) = self.stack.last() {
            // A list may sit at its key's own indent: "key:\n- item".
            let keeps_top = if for_list_item {
                top.indent < indent || (top.indent == indent && !top.is_list_item)
            } else {
                top.indent < indent
            };
            if keeps_top {
                break;
            }
            self.stack.pop();
        }
        self.stack
            .last()
            .map(|top| top.path.clone())
            .unwrap_or_default()
    }

    /// Reads `key: value`, `key:` or `key: |` under a parent, or says it is none.
    fn read_pair(&mut self, content: JsStr<'_>, indent: usize, parent: &JsString) -> bool {
        let colon = content.index_of(": ", 0);
        let key_end = match colon {
            Some(colon) => colon,
            None if content.ends_with(":") => content.len() - 1,
            None => return false,
        };
        if key_end == 0 {
            return false;
        }
        let raw_key = content.slice_to(key_end).trim();
        if !YAML_KEY.is_match(raw_key) {
            return false;
        }
        let key = bounded_key(unquote(raw_key));
        let path = join_path(parent, key.as_js());
        let rest = colon.map_or(JsStr::default(), |colon| {
            content.slice_from(colon + 2).trim()
        });
        self.pairs += 1;
        if rest.is_empty() || rest.starts_with("&") {
            if self.stack.len() < MAX_YAML_DEPTH {
                self.stack.push(YamlFrame {
                    indent,
                    path,
                    is_list_item: false,
                });
            }
            return true;
        }
        if rest.starts_with("|") || rest.starts_with(">") {
            self.block = Some(YamlBlock {
                path,
                indent,
                lines: Vec::new(),
            });
            return true;
        }
        self.collector
            .add_value(&path, text_value(clean_yaml_scalar(rest)));
        true
    }
}

/// YAML, read as key: value lines (`readYaml`). Not a YAML parser: keys nest by their
/// indentation, list items fold into "[]" (`servers[].password`), a block scalar (| or >) is one
/// value, and anchors, tags and flow collections are left as the text they are. That is what
/// configuration files and manifests are made of.
pub fn read_yaml(text: JsStr<'_>, is_truncated: bool) -> StructuredRead {
    let text = without_cut_last_line(text, is_truncated);
    let mut reader = YamlReader {
        collector: new_collector(),
        stack: Vec::new(),
        pairs: 0,
        block: None,
    };
    let mut leftover = Vec::new();
    let mut leftover_length = 0;
    for_each_line(text, |line, _| {
        let indent = count_indent(line);
        let content = line.slice_from(indent).trim_end();
        if let Some(block) = &mut reader.block {
            if content.is_empty() || indent > block.indent {
                block.lines.push(JsString::from(content));
                return true;
            }
            reader.flush_block();
        }
        if content.is_empty() || content.starts_with("#") || content == "---" || content == "..." {
            return true;
        }
        if content == "-" || content.starts_with("- ") {
            let parent = reader.parent_path(indent, true);
            let mut item_path = parent;
            if item_path.as_js().len() + 2 <= MAX_YAML_PATH_LENGTH {
                item_path.push_str("[]");
            }
            let item = content.slice_from(1).trim();
            if reader.stack.len() < MAX_YAML_DEPTH {
                reader.stack.push(YamlFrame {
                    indent,
                    path: item_path.clone(),
                    is_list_item: true,
                });
            }
            if item.is_empty() {
                return true;
            }
            // "- key: value" opens a mapping inside the item.
            if !reader.read_pair(item, indent + 2, &item_path) {
                reader
                    .collector
                    .add_value(&item_path, text_value(clean_yaml_scalar(item)));
                reader.pairs += 1;
            }
            return true;
        }
        let parent = reader.parent_path(indent, false);
        if !reader.read_pair(content, indent, &parent) && leftover_length < MAX_LEFTOVER_TEXT_LENGTH
        {
            leftover_length += append_leftover(&mut leftover, line);
        }
        true
    });
    reader.flush_block();
    StructuredRead {
        records: usize::from(reader.pairs > 0),
        is_structured: reader.pairs > 0,
        collector: reader.collector,
        leftover_text: joined(&leftover, "\n"),
    }
}

// MARKUP, READ AS TEXT.

/// The elements whose end is a line break in HTML's text.
const HTML_BLOCK_TAGS: [&str; 24] = [
    "p",
    "div",
    "br",
    "tr",
    "li",
    "ul",
    "ol",
    "table",
    "section",
    "article",
    "header",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "blockquote",
    "hr",
    "dt",
    "dd",
    "title",
];

/// The name of the element a tag opens or closes, lower-cased (`getTagName`).
pub fn tag_name(markup: JsStr<'_>) -> JsString {
    let start = if markup.at(1) == Some(47) { 2 } else { 1 };
    let mut end = start;
    while let Some(code) = markup.at(end) {
        if matches!(code, 32 | 9 | LINE_FEED | 13 | 47 | 62) {
            break;
        }
        end += 1;
    }
    markup.slice(start, end).to_lower_case()
}

/// The values of a tag's attributes, in order: `<a b="1" c='2'>` gives 1, 2
/// (`getAttributeValues`).
pub fn attribute_values(markup: JsStr<'_>) -> Vec<JsStr<'_>> {
    let mut values = Vec::new();
    let mut index = markup.index_of("=", 0);
    while let Some(at) = index.filter(|at| *at < markup.len()) {
        let mut start = at + 1;
        while matches!(markup.at(start), Some(32 | 9)) {
            start += 1;
        }
        match markup.at(start) {
            Some(quote @ (0x22 | 0x27)) => {
                let Some(end) = markup.index_of_unit(quote, start + 1) else {
                    break;
                };
                values.push(markup.slice(start + 1, end));
                index = markup.index_of("=", end + 1);
            }
            _ => index = markup.index_of("=", start),
        }
    }
    values
}

/// The entities a text's markup is written with that stand for one character
/// (`XML_ENTITIES`).
fn xml_entity(name: JsStr<'_>) -> Option<&'static str> {
    Some(match name.to_string().as_str() {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        // Node's table writes it as a plain space.
        "nbsp" => " ",
        "copy" => "©",
        "reg" => "®",
        "hellip" => "…",
        "ndash" => "–",
        "mdash" => "—",
        _ => return None,
    })
}

/// Text with `&amp;`, `&#64;` and `&#x40;` read as the characters they stand for
/// (`decodeXmlEntities`).
///
/// The semicolon after each ampersand is looked for once and kept while it lies ahead: Node looks
/// for it again from every ampersand, which reads a text of ampersands and no semicolon in time
/// that grows with the square of its length. The answers are the same.
pub fn decode_xml_entities(text: JsStr<'_>) -> JsString {
    let Some(mut ampersand) = text.index_of_unit(0x26, 0) else {
        return JsString::from(text);
    };
    let mut decoded = JsString::with_capacity(text.len());
    let mut start = 0;
    // The first semicolon at or after where one was last looked for; none when there is none.
    let mut next_semicolon: Option<Option<usize>> = None;
    loop {
        let semicolon = match next_semicolon {
            Some(Some(known)) if known > ampersand => Some(known),
            Some(None) => None,
            _ => {
                let found = text.index_of_unit(0x3b, ampersand + 1);
                next_semicolon = Some(found);
                found
            }
        };
        let semicolon = semicolon.filter(|semicolon| semicolon - ampersand <= 12);
        let Some(semicolon) = semicolon else {
            match text.index_of_unit(0x26, ampersand + 1) {
                Some(next) => {
                    ampersand = next;
                    continue;
                }
                None => break,
            }
        };
        let name = text.slice(ampersand + 1, semicolon);
        let mut character: Option<JsString> = xml_entity(name).map(JsString::from);
        if character.is_none() && name.starts_with("#") {
            let code = match name.at(1) {
                Some(0x78 | 0x58) => parse_int(name.slice_from(2), 16),
                _ => parse_int(name.slice_from(1), 10),
            };
            if let Some(code) = code.filter(|code| *code > 0.0 && *code <= 1_114_111.0) {
                let mut one = JsString::new();
                // Exact: a whole number from 1 to 0x10FFFF.
                one.push_code_point(code as u32);
                character = Some(one);
            }
        }
        if let Some(character) = character {
            decoded.push(text.slice(start, ampersand));
            decoded.push(character.as_js());
            start = semicolon + 1;
        }
        match text.index_of_unit(0x26, semicolon + 1) {
            Some(next) => ampersand = next,
            None => break,
        }
    }
    decoded.push(text.slice_from(start));
    decoded
}

/// Markup, read as the text a person would see (`markupToText`).
///
/// Tags go, and what they separated stays apart: a block's end is a line break, a cell's a tab,
/// any other tag a space, so `<td>a@b.co</td><td>12</td>` does not become one word. XML keeps its
/// attribute values - data lives there too (`<user email="...">`) - and HTML keeps a script's
/// text, where keys are pasted, but not a style's. A comment's text is kept: commented-out
/// settings still hold their values.
pub fn markup_to_text(text: JsStr<'_>, is_html: bool) -> JsString {
    let stripped = replace_html_markup(
        text,
        &|markup: JsStr<'_>| -> JsString {
            if markup.starts_with("<!--") {
                let end = if markup.ends_with("-->") {
                    markup.len().saturating_sub(3)
                } else {
                    markup.len()
                };
                let mut comment = JsString::from(" ");
                comment.push(markup.slice(4, end));
                comment.push_str(" ");
                return comment;
            }
            let name = tag_name(markup);
            if is_html {
                if name == "script" {
                    // A script's text: where a key or a token is pasted.
                    let open = markup.index_of(">", 0);
                    let close = markup.last_index_of("<");
                    return match (open, close) {
                        (Some(open), Some(close)) if close > open => {
                            let mut script = JsString::from(" ");
                            script.push(markup.slice(open + 1, close));
                            script.push_str(" ");
                            script
                        }
                        (None, Some(close)) => {
                            let mut script = JsString::from(" ");
                            script.push(markup.slice_to(close));
                            script.push_str(" ");
                            script
                        }
                        _ => JsString::from(" "),
                    };
                }
                if name == "td" || name == "th" {
                    return JsString::from("\t");
                }
                let is_block = HTML_BLOCK_TAGS.iter().any(|block| name == *block);
                return JsString::from(if is_block { "\n" } else { " " });
            }
            if markup.at(1) == Some(47) {
                return JsString::from("\n");
            }
            let values = attribute_values(markup);
            if values.is_empty() {
                return JsString::from(" ");
            }
            let mut attributes = JsString::from(" ");
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    attributes.push_str(" ");
                }
                attributes.push(*value);
            }
            attributes.push_str(" ");
            attributes
        },
        is_html,
    );
    decode_xml_entities(stripped.as_js())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn js(text: &str) -> JsString {
        JsString::from(text)
    }

    fn fields_of(read: &StructuredRead) -> Vec<(String, Vec<String>)> {
        read.collector
            .fields()
            .iter()
            .map(|field| {
                (
                    field.path.to_string(),
                    field
                        .values
                        .iter()
                        .map(|value| match value {
                            FieldValue::Text(text) => text.to_string(),
                            other => format!("{other:?}"),
                        })
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn lines_are_read_without_their_endings() {
        let mut lines = Vec::new();
        for_each_line(js("a\r\nb\n\nc\n").as_js(), |line, index| {
            lines.push((line.to_string(), index));
            true
        });
        assert_eq!(
            lines,
            [
                ("a".to_string(), 0),
                ("b".to_string(), 1),
                (String::new(), 2),
                ("c".to_string(), 3)
            ]
        );
        assert_eq!(without_cut_last_line(js("a\nb").as_js(), true), "a");
        assert_eq!(without_cut_last_line(js("ab").as_js(), true), "");
    }

    #[test]
    fn a_quoted_cell_holds_the_delimiter_quotes_and_line_breaks() {
        let rows = parse_delimited_rows(js("a,\"b,\"\"c\"\"\nd\"\r\n,\n").as_js(), 0x2c, 10);
        let cells: Vec<Vec<String>> = rows
            .rows
            .iter()
            .map(|row| row.iter().map(JsString::to_string).collect())
            .collect();
        assert_eq!(cells, [vec!["a", "b,\"c\"\nd"], vec!["", ""]]);
        assert_eq!(rows.total_rows, 2);
        assert!(!rows.ended_inside_quotes);
        assert!(parse_delimited_rows(js("a,\"b").as_js(), 0x2c, 10).ended_inside_quotes);
    }

    #[test]
    fn each_format_is_read_into_its_fields() {
        let csv = read_delimited(
            js("name,email\nAnn,ann@acme.io\nBob,bob@acme.io\n").as_js(),
            0x2c,
            false,
            |_| false,
        );
        assert_eq!(
            fields_of(&csv),
            [
                (
                    "name".to_string(),
                    vec!["Ann".to_string(), "Bob".to_string()]
                ),
                (
                    "email".to_string(),
                    vec!["ann@acme.io".to_string(), "bob@acme.io".to_string()]
                )
            ]
        );
        assert_eq!(csv.records, 2);
        let env = read_key_value(
            js("# c\n[db]\nexport PASSWORD=\"x y\" # old\nnot a pair\n").as_js(),
            false,
        );
        assert_eq!(
            fields_of(&env),
            [("db.PASSWORD".to_string(), vec!["x y".to_string()])]
        );
        assert_eq!(env.leftover_text, "not a pair");
        let yaml = read_yaml(
            js("db:\n  users:\n  - name: ann\n    pass: x\nnote: |\n  one\n  two\n").as_js(),
            false,
        );
        assert_eq!(
            fields_of(&yaml),
            [
                ("db.users[].name".to_string(), vec!["ann".to_string()]),
                ("db.users[].pass".to_string(), vec!["x".to_string()]),
                ("note".to_string(), vec!["one\ntwo".to_string()])
            ]
        );
        let walked = read_json(js("[{\"a\":1},{\"a\":\"x\\u0041").as_js(), true, false);
        assert_eq!(
            fields_of(&walked),
            [("a".to_string(), vec!["1".to_string()])]
        );
        assert_eq!(walked.records, 2);
    }

    #[test]
    fn markup_is_read_as_its_text() {
        assert_eq!(
            markup_to_text(
                js("<p>a&amp;b</p><td>x</td><script>k=1</script><style>s</style>").as_js(),
                true
            ),
            "\na&b\n\tx\t k=1  "
        );
        assert_eq!(
            markup_to_text(js("<u e=\"a@b.co\">&#64;&#x41;</u>").as_js(), false),
            " a@b.co @A\n"
        );
    }

    #[test]
    fn parse_int_reads_as_javascript_does() {
        let read = |text: &str, radix| parse_int(js(text).as_js(), radix);
        assert_eq!(read(" 1f", 16), Some(31.0));
        assert_eq!(read("0x41", 16), Some(65.0));
        assert_eq!(read("-1", 16), Some(-1.0));
        assert_eq!(read("12a", 10), Some(12.0));
        assert_eq!(read("x", 16), None);
        assert_eq!(char_code_of(-1.0), 0xffff);
        assert_eq!(
            decode_json_string(js("a\\tb\\rc\\bd\\fe\\u0041\\").as_js()),
            "a\tb\rc\u{8}d\u{c}eA"
        );
        assert_eq!(decode_xml_entities(js("a & b & c").as_js()), "a & b & c");
        assert!(markup_to_text(js("<!-- open comment").as_js(), true)
            .to_string()
            .contains("open comment"));

        // R4-SANDBOX-004: deeply nested JSON prefix & deeply indented YAML remain bounded.
        let deep_json = format!(
            "{}\"secret\":\"v\"{}",
            "{\"a\":".repeat(500),
            "}".repeat(500)
        );
        let parsed_json = read_json(js(&deep_json).as_js(), true, false);
        assert!(parsed_json.collector.fields().len() <= 5);

        let mut deep_yaml = String::new();
        for depth in 0..200 {
            deep_yaml.push_str(&" ".repeat(depth * 2));
            deep_yaml.push_str("long_yaml_segment_name:\n");
        }
        deep_yaml.push_str(&" ".repeat(400));
        deep_yaml.push_str("leaf: val\n");
        let parsed_yaml = read_yaml(js(&deep_yaml).as_js(), false);
        for field in parsed_yaml.collector.fields() {
            assert!(field.path.as_js().len() <= MAX_YAML_PATH_LENGTH);
        }
    }
}
