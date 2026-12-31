//! Word (DOCX), Excel (XLSX), and PowerPoint (PPTX) text and table extractors — port of Node's
//! `DataSecurity/Content/OfficeDocuments.ts`.

use crate::field_collector::{FieldCollector, FieldCollectorLimits};
use crate::field_value::{FieldValue, MAX_FIELD_VALUE_LENGTH};
use crate::js::{JsStr, JsString};
use crate::text_readers::{decode_xml_entities, looks_like_header_row};
use crate::text_scanner::MAX_SCANNED_TEXT_LENGTH;
use crate::zip_reader::{ZipEntry, ZipError, ZipReader};
use std::collections::{BTreeMap, HashMap};

/// Supported Office Open XML document families (`OfficeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeKind {
    /// WordprocessingML (`DOCX`).
    Word,
    /// SpreadsheetML (`XLSX`).
    Excel,
    /// PresentationML (`PPTX`).
    PowerPoint,
}

const WORD_EXTENSIONS: [&str; 3] = ["docx", "docm", "dotx"];
const EXCEL_EXTENSIONS: [&str; 3] = ["xlsx", "xlsm", "xltx"];
const POWERPOINT_EXTENSIONS: [&str; 3] = ["pptx", "pptm", "potx"];

const MAX_SHEETS: usize = 20;
const MAX_SHEET_ROWS_COLLECTED: usize = 1_000;
const MAX_SHARED_STRINGS: usize = 200_000;

/// Extracted free text from a DOCX or PPTX archive (`OfficeText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficeText {
    /// Extracted document text.
    pub text: String,
    /// Non-fatal part-level warnings.
    pub warnings: Vec<String>,
    /// True if any part or the archive was truncated.
    pub is_partial: bool,
}

/// Extracted tabular cells from an XLSX workbook (`OfficeTable`).
#[derive(Debug)]
pub struct OfficeTable {
    /// Collected cell values keyed by `<sheet>.<column>`.
    pub collector: FieldCollector,
    /// Total data rows across all read sheets.
    pub records: usize,
    /// Non-fatal warnings (skipped sheets, unread shared strings, etc.).
    pub warnings: Vec<String>,
    /// True if truncated by sheet/entry/archive limits.
    pub is_partial: bool,
}

/// Rows parsed from a single worksheet XML (`SheetRows`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetRows {
    /// Collected rows, each mapping column letters (`"A"`, `"B"`, ...) to cell text.
    pub rows: Vec<BTreeMap<String, String>>,
    /// Total row count in the sheet (max of seen rows and `<dimension>` range).
    pub total_rows: usize,
}

/// Identifies the Office Open XML kind from file extension or well-known archive entries.
pub fn get_office_kind(zip: &ZipReader<'_>, extension: &str) -> Option<OfficeKind> {
    if WORD_EXTENSIONS.contains(&extension) {
        return Some(OfficeKind::Word);
    }
    if EXCEL_EXTENSIONS.contains(&extension) {
        return Some(OfficeKind::Excel);
    }
    if POWERPOINT_EXTENSIONS.contains(&extension) {
        return Some(OfficeKind::PowerPoint);
    }
    for entry in zip.entries() {
        match entry.name.as_str() {
            "word/document.xml" => return Some(OfficeKind::Word),
            "xl/workbook.xml" => return Some(OfficeKind::Excel),
            "ppt/presentation.xml" => return Some(OfficeKind::PowerPoint),
            _ => {}
        }
    }
    None
}

fn decode_entities_str(text: &str) -> String {
    decode_xml_entities(JsString::from(text).as_js()).to_string()
}

fn find_tag_end(xml: &str, from: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate().skip(from) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(idx);
        }
    }
    None
}

fn name_of(tag: &str, from: usize) -> &str {
    let bytes = tag.as_bytes();
    let mut end = from;
    while end < bytes.len() {
        if matches!(bytes[end], b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>') {
            break;
        }
        end += 1;
    }
    tag.get(from..end).unwrap_or("")
}

/// One event produced by [`walk_xml`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlEvent<'a> {
    /// Opening tag (`name`, raw opening tag text for attribute lookup).
    Open {
        /// Element tag name.
        name: &'a str,
        /// Full raw opening tag (e.g. `<c r="A1" t="s">`).
        tag: &'a str,
    },
    /// Closing tag (also emitted immediately after `Open` for self-closing tags).
    Close(&'a str),
    /// Decoded text node or raw CDATA payload.
    Text(&'a str),
}

/// Walks machine-written XML one tag at a time (`walkXml`).
pub fn walk_xml(xml: &str, mut on_event: impl FnMut(XmlEvent<'_>)) {
    let mut index = 0usize;
    while index < xml.len() {
        let Some(rel_open) = xml[index..].find('<') else {
            let decoded = decode_entities_str(&xml[index..]);
            on_event(XmlEvent::Text(&decoded));
            return;
        };
        let open = index + rel_open;
        if open > index {
            let decoded = decode_entities_str(&xml[index..open]);
            on_event(XmlEvent::Text(&decoded));
        }
        let rest = &xml[open..];
        if rest.starts_with("<!--") {
            let Some(rel_end) = xml[open + 4..].find("-->") else {
                return;
            };
            index = open + 4 + rel_end + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let Some(rel_end) = xml[open + 9..].find("]]>") else {
                return;
            };
            on_event(XmlEvent::Text(&xml[open + 9..open + 9 + rel_end]));
            index = open + 9 + rel_end + 3;
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            let Some(rel_end) = xml[open + 2..].find('>') else {
                return;
            };
            index = open + 2 + rel_end + 1;
            continue;
        }
        let Some(end) = find_tag_end(xml, open + 1) else {
            return;
        };
        let tag = &xml[open..=end];
        if tag.as_bytes().get(1) == Some(&b'/') {
            on_event(XmlEvent::Close(name_of(tag, 2)));
        } else {
            let name = name_of(tag, 1);
            on_event(XmlEvent::Open { name, tag });
            if tag.len() >= 2 && tag.as_bytes()[tag.len() - 2] == b'/' {
                on_event(XmlEvent::Close(name));
            }
        }
        index = end + 1;
    }
}

/// Extracts and decodes a single XML attribute from an opening tag (`getXmlAttribute`).
pub fn get_xml_attribute(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = tag.get(from..)?.find(name) {
        let at = from + rel;
        let before = at.checked_sub(1).and_then(|i| bytes.get(i).copied());
        let mut after = at + name.len();
        while bytes.get(after) == Some(&b' ') {
            after += 1;
        }
        let is_attr =
            matches!(before, Some(b' ' | b'\t' | b'\n' | b'\r')) && bytes.get(after) == Some(&b'=');
        if is_attr {
            let mut value_start = after + 1;
            while bytes.get(value_start) == Some(&b' ') {
                value_start += 1;
            }
            let quote = bytes.get(value_start).copied()?;
            if quote == b'"' || quote == b'\'' {
                let rest = tag.get(value_start + 1..)?;
                let rel_end = rest.find(char::from(quote))?;
                return Some(decode_entities_str(&rest[..rel_end]));
            }
            return None;
        }
        from = at + name.len();
    }
    None
}

fn office_xml_to_text(xml: &str, paragraph: &str, tab: &str, breaks: &[&str]) -> String {
    let mut pieces: Vec<String> = Vec::new();
    let mut length = 0usize;

    walk_xml(xml, |event| match event {
        XmlEvent::Open { name, .. } => {
            if length >= MAX_SCANNED_TEXT_LENGTH {
                return;
            }
            if name == tab {
                pieces.push("\t".to_string());
                length += 1;
            } else if breaks.contains(&name) {
                pieces.push("\n".to_string());
                length += 1;
            }
        }
        XmlEvent::Close(name) => {
            if length < MAX_SCANNED_TEXT_LENGTH && name == paragraph {
                pieces.push("\n".to_string());
                length += 1;
            }
        }
        XmlEvent::Text(text) => {
            if length < MAX_SCANNED_TEXT_LENGTH && !text.trim().is_empty() {
                length += text.encode_utf16().count();
                pieces.push(text.to_string());
            }
        }
    });

    pieces.concat()
}

fn is_word_text_part(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("word/") else {
        return false;
    };
    let Some(stem) = rest.strip_suffix(".xml") else {
        return false;
    };
    if matches!(stem, "document" | "footnotes" | "endnotes" | "comments") {
        return true;
    }
    for prefix in ["header", "footer"] {
        if let Some(num) = stem.strip_prefix(prefix) {
            if (1..=4).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn numbered_part(name: &str, prefix: &str, suffix: &str) -> Option<usize> {
    let middle = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if !(1..=5).contains(&middle.len()) || !middle.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    middle.parse::<usize>().ok()
}

fn read_parts(
    zip: &mut ZipReader<'_>,
    parts: &[ZipEntry],
    to_text: impl Fn(&str) -> String,
) -> Result<OfficeText, ZipError> {
    let mut texts: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut is_partial = zip.is_truncated();
    let mut length = 0usize;

    for part in parts {
        if length >= MAX_SCANNED_TEXT_LENGTH {
            is_partial = true;
            break;
        }
        match zip.read_text(&part.name) {
            Ok(Some((xml, part_partial))) => {
                let text = to_text(&xml);
                length += text.encode_utf16().count();
                texts.push(text);
                is_partial = is_partial || part_partial;
            }
            Ok(None) => {}
            Err(err) if err.is_zip_bomb => return Err(err),
            Err(err) => {
                warnings.push(format!("{} could not be read: {}", part.name, err.message));
            }
        }
    }

    Ok(OfficeText {
        text: texts.join("\n"),
        warnings,
        is_partial,
    })
}

/// Extracts paragraphs from a Word document (`readWordDocument`).
pub fn read_word_document(zip: &mut ZipReader<'_>) -> Result<OfficeText, ZipError> {
    let mut parts: Vec<ZipEntry> = zip
        .entries()
        .iter()
        .filter(|entry| is_word_text_part(&entry.name))
        .cloned()
        .collect();
    parts.sort_by_key(|entry| {
        if entry.name == "word/document.xml" {
            0
        } else {
            1
        }
    });
    read_parts(zip, &parts, |xml| {
        office_xml_to_text(xml, "w:p", "w:tab", &["w:br", "w:cr"])
    })
}

/// Extracts slides and speaker notes from a PowerPoint presentation (`readPresentation`).
pub fn read_presentation(zip: &mut ZipReader<'_>) -> Result<OfficeText, ZipError> {
    let mut slides: Vec<(usize, ZipEntry)> = zip
        .entries()
        .iter()
        .filter_map(|entry| {
            numbered_part(&entry.name, "ppt/slides/slide", ".xml").map(|n| (n, entry.clone()))
        })
        .collect();
    slides.sort_by_key(|(n, _)| *n);

    let mut notes: Vec<(usize, ZipEntry)> = zip
        .entries()
        .iter()
        .filter_map(|entry| {
            numbered_part(&entry.name, "ppt/notesSlides/notesSlide", ".xml")
                .map(|n| (n, entry.clone()))
        })
        .collect();
    notes.sort_by_key(|(n, _)| *n);

    let parts: Vec<ZipEntry> = slides
        .into_iter()
        .chain(notes)
        .map(|(_, entry)| entry)
        .collect();
    read_parts(zip, &parts, |xml| {
        office_xml_to_text(xml, "a:p", "a:tab", &["a:br"])
    })
}

fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = units + ch.len_utf16();
        if next > max_units {
            break;
        }
        units = next;
        end = idx + ch.len_utf8();
    }
    text[..end].to_string()
}

/// Parses `xl/sharedStrings.xml`, joining `<t>` runs inside `<si>` while skipping `<rPh>`.
pub fn parse_shared_strings(xml: &str) -> Vec<String> {
    let mut strings: Vec<String> = Vec::new();
    let mut current: Option<Vec<String>> = None;
    let mut in_text = false;
    let mut phonetic_depth = 0usize;

    walk_xml(xml, |event| match event {
        XmlEvent::Open { name, .. } => match name {
            "si" => current = Some(Vec::new()),
            "rPh" => phonetic_depth += 1,
            "t" => in_text = true,
            _ => {}
        },
        XmlEvent::Close(name) => match name {
            "si" => {
                if let Some(parts) = current.take() {
                    if strings.len() < MAX_SHARED_STRINGS {
                        strings.push(truncate_utf16(&parts.concat(), MAX_FIELD_VALUE_LENGTH));
                    }
                }
            }
            "rPh" => phonetic_depth = phonetic_depth.saturating_sub(1),
            "t" => in_text = false,
            _ => {}
        },
        XmlEvent::Text(text) => {
            if in_text && phonetic_depth == 0 {
                if let Some(parts) = current.as_mut() {
                    parts.push(text.to_string());
                }
            }
        }
    });

    strings
}

fn column_number(letters: &str) -> usize {
    let mut num = 0usize;
    for b in letters.bytes() {
        if b.is_ascii_uppercase() {
            num = num * 26 + ((b - b'A') as usize + 1);
        }
    }
    num
}

fn column_letters(mut num: usize) -> String {
    let mut chars = Vec::new();
    while num > 0 {
        let rem = (num - 1) % 26;
        chars.push((b'A' + rem as u8) as char);
        num = (num - 1) / 26;
    }
    chars.into_iter().rev().collect()
}

fn leading_column_letters(reference: &str) -> &str {
    let count = reference
        .bytes()
        .take(3)
        .take_while(|b| b.is_ascii_uppercase())
        .count();
    &reference[..count]
}

fn dimension_last_row(range: &str) -> usize {
    let Some((_, right)) = range.rsplit_once(':') else {
        return 0;
    };
    let letters = leading_column_letters(right);
    if letters.is_empty() {
        return 0;
    }
    let digits = &right[letters.len()..];
    if (1..=7).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
        digits.parse::<usize>().unwrap_or(0)
    } else {
        0
    }
}

/// Maximum distinct columns retained per worksheet row (matches CSV/FieldCollector limits).
const MAX_SHEET_COLUMNS: usize = 500;
/// Maximum cumulative materialized cell bytes across a single worksheet before stopping collection
/// (prevents OOM amplification from thousands of shared-string references).
const MAX_SHEET_CELL_BYTES: usize = 16 * 1024 * 1024;

/// Parses a single Excel worksheet XML (`parseSheet`).
pub fn parse_sheet(xml: &str, shared_strings: &[String]) -> SheetRows {
    let mut rows: Vec<BTreeMap<String, String>> = Vec::new();
    let mut total_rows = 0usize;
    let mut declared_last_row = 0usize;
    let mut collected_bytes = 0usize;
    let mut row: Option<BTreeMap<String, String>> = None;
    let mut column = String::new();
    let mut previous_column = 0usize;
    let mut cell_type = String::new();
    let mut value: Vec<String> = Vec::new();
    let mut capture = false;
    let mut in_inline_string = false;

    walk_xml(xml, |event| match event {
        XmlEvent::Open { name, tag } => match name {
            "dimension" => {
                if let Some(range) = get_xml_attribute(tag, "ref") {
                    declared_last_row = dimension_last_row(&range);
                }
            }
            "row" => {
                total_rows += 1;
                row = if rows.len() < MAX_SHEET_ROWS_COLLECTED
                    && collected_bytes < MAX_SHEET_CELL_BYTES
                {
                    Some(BTreeMap::new())
                } else {
                    None
                };
                previous_column = 0;
            }
            "c" => {
                let reference = get_xml_attribute(tag, "r").unwrap_or_default();
                let letters = leading_column_letters(&reference);
                if letters.is_empty() {
                    previous_column += 1;
                    column = column_letters(previous_column);
                } else {
                    previous_column = column_number(letters);
                    column = letters.to_string();
                }
                cell_type = get_xml_attribute(tag, "t").unwrap_or_default();
                value.clear();
            }
            "v" => capture = !in_inline_string,
            "is" => in_inline_string = true,
            "t" => capture = in_inline_string,
            _ => {}
        },
        XmlEvent::Close(name) => match name {
            "v" | "t" => capture = false,
            "is" => in_inline_string = false,
            "c" => {
                if let Some(row_map) = row.as_mut() {
                    if row_map.len() < MAX_SHEET_COLUMNS && collected_bytes < MAX_SHEET_CELL_BYTES {
                        let raw = value.concat();
                        let text: &str = match cell_type.as_str() {
                            "s" => raw
                                .trim()
                                .parse::<usize>()
                                .ok()
                                .and_then(|idx| shared_strings.get(idx))
                                .map(String::as_str)
                                .unwrap_or_default(),
                            "b" => {
                                if raw == "1" {
                                    "TRUE"
                                } else {
                                    "FALSE"
                                }
                            }
                            _ => raw.as_str(),
                        };
                        if !text.is_empty() {
                            let truncated = truncate_utf16(text, MAX_FIELD_VALUE_LENGTH);
                            collected_bytes = collected_bytes
                                .saturating_add(column.len())
                                .saturating_add(truncated.len());
                            row_map.insert(column.clone(), truncated);
                        }
                    }
                }
            }
            "row" => {
                if let Some(completed) = row.take() {
                    rows.push(completed);
                }
            }
            _ => {}
        },
        XmlEvent::Text(text) => {
            if capture {
                value.push(text.to_string());
            }
        }
    });

    SheetRows {
        rows,
        total_rows: total_rows.max(declared_last_row),
    }
}

fn list_sheets(zip: &mut ZipReader<'_>) -> Vec<(String, String)> {
    let mut sheets: Vec<(String, String)> = Vec::new();
    let workbook = zip.read_text("xl/workbook.xml").ok().flatten();
    let rels = zip.read_text("xl/_rels/workbook.xml.rels").ok().flatten();

    if let (Some((wb_xml, _)), Some((rels_xml, _))) = (workbook, rels) {
        let mut targets: HashMap<String, String> = HashMap::new();
        walk_xml(&rels_xml, |event| {
            if let XmlEvent::Open {
                name: "Relationship",
                tag,
            } = event
            {
                if let (Some(id), Some(target)) = (
                    get_xml_attribute(tag, "Id"),
                    get_xml_attribute(tag, "Target"),
                ) {
                    let resolved = if let Some(stripped) = target.strip_prefix('/') {
                        stripped.to_string()
                    } else {
                        format!("xl/{}", target.strip_prefix("./").unwrap_or(&target))
                    };
                    targets.insert(id, resolved);
                }
            }
        });
        walk_xml(&wb_xml, |event| {
            if let XmlEvent::Open { name: "sheet", tag } = event {
                let raw_sheet_name = get_xml_attribute(tag, "name").unwrap_or_default();
                let sheet_name = truncate_utf16(&raw_sheet_name, 256);
                let rel_id = get_xml_attribute(tag, "r:id");
                if let Some(part) = rel_id.and_then(|id| targets.get(&id)).cloned() {
                    if !sheet_name.is_empty() {
                        sheets.push((sheet_name, part));
                    }
                }
            }
        });
    }

    if !sheets.is_empty() {
        return sheets;
    }

    let mut fallback: Vec<(usize, String, String)> = zip
        .entries()
        .iter()
        .filter_map(|entry| {
            numbered_part(&entry.name, "xl/worksheets/sheet", ".xml")
                .map(|n| (n, format!("Sheet{n}"), entry.name.clone()))
        })
        .collect();
    fallback.sort_by_key(|(n, _, _)| *n);
    fallback
        .into_iter()
        .map(|(_, name, part)| (name, part))
        .collect()
}

/// Extracts tabular columns across an Excel workbook's sheets (`readWorkbook`).
pub fn read_workbook(
    zip: &mut ZipReader<'_>,
    is_sensitive: impl Fn(JsStr<'_>) -> bool,
) -> Result<OfficeTable, ZipError> {
    let mut collector = FieldCollector::new(FieldCollectorLimits {
        max_value_length: MAX_FIELD_VALUE_LENGTH,
        ..FieldCollectorLimits::default()
    });
    let mut warnings: Vec<String> = Vec::new();
    let mut is_partial = zip.is_truncated();
    let mut records = 0usize;
    let mut shared_strings: Vec<String> = Vec::new();

    match zip.read_text("xl/sharedStrings.xml") {
        Ok(Some((xml, part_partial))) => {
            shared_strings = parse_shared_strings(&xml);
            is_partial = is_partial || part_partial;
        }
        Ok(None) => {}
        Err(err) if err.is_zip_bomb => return Err(err),
        Err(_) => {
            warnings.push("The workbook's shared strings could not be read.".to_string());
        }
    }

    let sheets = list_sheets(zip);
    if sheets.len() > MAX_SHEETS {
        warnings.push(format!(
            "Only the first {MAX_SHEETS} of the workbook's {} sheets were read.",
            sheets.len()
        ));
        is_partial = true;
    }

    for (sheet_name, part) in sheets.iter().take(MAX_SHEETS) {
        let xml_pair = match zip.read_text(part) {
            Ok(Some(pair)) => pair,
            Ok(None) => continue,
            Err(err) if err.is_zip_bomb => return Err(err),
            Err(_) => {
                warnings.push(format!("The sheet {sheet_name} could not be read."));
                continue;
            }
        };
        is_partial = is_partial || xml_pair.1;
        let parsed = parse_sheet(&xml_pair.0, &shared_strings);
        if parsed.rows.is_empty() {
            continue;
        }

        let first = &parsed.rows[0];
        let first_cells: Vec<JsString> =
            first.values().map(|v| JsString::from(v.as_str())).collect();
        let has_header =
            parsed.rows.len() > 1 && looks_like_header_row(&first_cells, &is_sensitive);
        let headers: Option<&BTreeMap<String, String>> = has_header.then_some(first);

        for row in parsed.rows.iter().skip(usize::from(has_header)) {
            for (letters, text) in row {
                let header_raw = headers
                    .and_then(|h| h.get(letters))
                    .map(String::as_str)
                    .unwrap_or(letters.as_str())
                    .trim();
                let header = truncate_utf16(header_raw, 256);
                let field_name = JsString::from(format!("{sheet_name}.{header}").as_str());
                let field_val = JsString::from(text.as_str());
                collector.add_value(&field_name, FieldValue::Text(field_val));
            }
        }

        records += parsed.total_rows.saturating_sub(usize::from(has_header));
    }

    Ok(OfficeTable {
        collector,
        records,
        warnings,
        is_partial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let local_offset = out.len() as u32;
            let len = data.len() as u32;
            let name_bytes = name.as_bytes();
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0x0800u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0x0800u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        let count = entries.len() as u16;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn xml_walker_and_attribute_reader_handle_comments_cdata_pis_and_edge_cases() {
        let mut texts = Vec::new();
        walk_xml(
            "<?xml version=\"1.0\"?><!DOCTYPE doc><!-- ignored --><root a = 'x&amp;y' b=unquoted><![CDATA[raw <text>]]>tail",
            |ev| match ev {
                XmlEvent::Open { tag, .. } => {
                    assert_eq!(get_xml_attribute(tag, "a").as_deref(), Some("x&y"));
                    assert_eq!(get_xml_attribute(tag, "b"), None);
                    assert_eq!(get_xml_attribute(tag, "missing"), None);
                }
                XmlEvent::Text(t) => texts.push(t.to_string()),
                XmlEvent::Close(_) => {}
            },
        );
        assert_eq!(texts, vec!["raw <text>", "tail"]);

        // Truncated constructs terminate cleanly without panicking.
        for truncated in [
            "<!-- unclosed comment",
            "<![CDATA[unclosed cdata",
            "<?xml unclosed",
            "<unclosed attr=\"x\"",
        ] {
            let mut events = 0usize;
            walk_xml(truncated, |_| events += 1);
            assert_eq!(events, 0, "{truncated}");
        }
    }

    #[test]
    fn detects_office_kinds_and_reads_word_powerpoint_and_excel_workbooks() -> Result<(), ZipError>
    {
        // Word document with document.xml, header1.xml, footnotes.xml, tabs and breaks.
        let docx_bytes = make_stored_zip(&[
            (
                "word/header1.xml",
                b"<w:hdr><w:p><w:r><w:t>Confidential Header</w:t></w:r></w:p></w:hdr>",
            ),
            (
                "word/document.xml",
                b"<w:document><w:body><w:p><w:r><w:t>Hello</w:t><w:tab/><w:t>World</w:t><w:br/><w:t>Line2</w:t></w:r></w:p></w:body></w:document>",
            ),
            (
                "word/footnotes.xml",
                b"<w:footnotes><w:p><w:r><w:t>Note</w:t></w:r></w:p></w:footnotes>",
            ),
            ("word/styles.xml", b"<w:styles/>"),
        ]);
        let mut zip = ZipReader::open(&docx_bytes)?;
        assert_eq!(get_office_kind(&zip, "docx"), Some(OfficeKind::Word));
        assert_eq!(get_office_kind(&zip, ""), Some(OfficeKind::Word));
        let doc = read_word_document(&mut zip)?;
        assert!(doc.text.contains("Hello\tWorld\nLine2"));
        assert!(doc.text.contains("Confidential Header"));
        assert!(doc.text.contains("Note"));
        assert!(!doc.is_partial);

        // PowerPoint slides + speaker notes.
        let pptx_bytes = make_stored_zip(&[
            ("ppt/presentation.xml", b"<p:presentation/>"),
            (
                "ppt/slides/slide2.xml",
                b"<p:sld><a:p><a:r><a:t>Slide Two</a:t></a:r></a:p></p:sld>",
            ),
            (
                "ppt/slides/slide1.xml",
                b"<p:sld><a:p><a:r><a:t>Slide One</a:t><a:tab/><a:br/></a:r></a:p></p:sld>",
            ),
            (
                "ppt/notesSlides/notesSlide1.xml",
                b"<p:notes><a:p><a:r><a:t>Speaker note</a:t></a:r></a:p></p:notes>",
            ),
        ]);
        let mut zip = ZipReader::open(&pptx_bytes)?;
        assert_eq!(get_office_kind(&zip, "pptx"), Some(OfficeKind::PowerPoint));
        assert_eq!(get_office_kind(&zip, ""), Some(OfficeKind::PowerPoint));
        let pres = read_presentation(&mut zip)?;
        assert!(pres.text.contains("Slide One"));
        assert!(pres.text.contains("Slide Two"));
        assert!(pres.text.contains("Speaker note"));

        // Excel workbook with shared strings (including phonetic <rPh> skipped), rels (both
        // relative and leading-slash targets), boolean cells, inline strings, implicit column
        // refs, dimension range, and empty sheet.
        let shared =
            b"<sst><si><t>email</t><rPh><t>ignored</t></rPh></si><si><t>ann@acme.io</t></si></sst>";
        let workbook = b"<workbook><sheets><sheet name=\"Users\" r:id=\"rId1\"/><sheet name=\"Extra\" r:id=\"rId2\"/><sheet name=\"Empty\" r:id=\"rId3\"/></sheets></workbook>";
        let rels = b"<Relationships><Relationship Id=\"rId1\" Target=\"./worksheets/sheet1.xml\"/><Relationship Id=\"rId2\" Target=\"/xl/worksheets/sheet2.xml\"/><Relationship Id=\"rId3\" Target=\"worksheets/sheet3.xml\"/></Relationships>";
        let sheet1 = b"<worksheet><dimension ref=\"A1:D10\"/><sheetData><row><c r=\"A1\" t=\"s\"><v>0</v></c><c r=\"B1\" t=\"inlineStr\"><is><t>active</t></is></c><c t=\"inlineStr\"><is><t>flag</t></is></c></row><row><c r=\"A2\" t=\"s\"><v>1</v></c><c r=\"B2\" t=\"b\"><v>1</v></c><c t=\"b\"><v>0</v></c></row></sheetData></worksheet>";
        let sheet2 =
            b"<worksheet><sheetData><row><c r=\"AA1\"><v>val</v></c></row></sheetData></worksheet>";
        let sheet3 = b"<worksheet><sheetData/></worksheet>";
        let xlsx_bytes = make_stored_zip(&[
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/sharedStrings.xml", shared),
            ("xl/worksheets/sheet1.xml", sheet1),
            ("xl/worksheets/sheet2.xml", sheet2),
            ("xl/worksheets/sheet3.xml", sheet3),
        ]);
        let mut zip = ZipReader::open(&xlsx_bytes)?;
        assert_eq!(get_office_kind(&zip, "xlsx"), Some(OfficeKind::Excel));
        assert_eq!(get_office_kind(&zip, ""), Some(OfficeKind::Excel));
        let table = read_workbook(&mut zip, |_| false)?;
        assert!(table.records >= 10);
        assert!(table.warnings.is_empty());
        assert!(table
            .collector
            .fields()
            .iter()
            .any(|f| f.path == "Users.email"));

        // Fallback sheet discovery without workbook.xml.rels, plus unknown ZIP kind.
        let fallback_xlsx = make_stored_zip(&[
            ("xl/worksheets/sheet2.xml", sheet2),
            ("xl/worksheets/sheet1.xml", sheet1),
        ]);
        let mut zip = ZipReader::open(&fallback_xlsx)?;
        assert_eq!(get_office_kind(&zip, ""), None);
        let _ = read_workbook(&mut zip, |_| false)?;
        assert_eq!(dimension_last_row("A1"), 0);
        assert_eq!(dimension_last_row("A1:123"), 0);
        assert_eq!(dimension_last_row("A1:Bnotnum"), 0);
        assert_eq!(column_letters(27), "AA");
        assert!(!is_word_text_part("other/document.xml"));
        assert!(!is_word_text_part("word/document.bin"));
        assert!(is_word_text_part("word/header12.xml"));
        assert_eq!(
            numbered_part("xl/worksheets/sheetabc.xml", "xl/worksheets/sheet", ".xml"),
            None
        );

        // Workbook with > MAX_SHEETS triggers partial warning; leading-slash rel target resolves.
        let mut many_entries: Vec<(String, Vec<u8>)> = Vec::new();
        for i in 1..=(MAX_SHEETS + 2) {
            many_entries.push((
                format!("xl/worksheets/sheet{i}.xml"),
                b"<worksheet><sheetData><row><c r=\"A1\" t=\"inlineStr\"><is><t>v</t></is></c></row></sheetData></worksheet>".to_vec(),
            ));
        }
        let borrowed: Vec<(&str, &[u8])> = many_entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        let many_zip = make_stored_zip(&borrowed);
        let mut zip = ZipReader::open(&many_zip)?;
        let table = read_workbook(&mut zip, |_| false)?;
        assert!(table.is_partial);
        assert!(table.warnings.iter().any(|w| w.contains("Only the first")));

        // Leading-slash rel target and missing sheet target are handled cleanly.
        let slash_wb = b"<workbook><sheets><sheet name=\"Root\" r:id=\"rId1\"/><sheet name=\"Ghost\" r:id=\"rId2\"/></sheets></workbook>";
        let slash_rels = b"<Relationships><Relationship Id=\"rId1\" Target=\"/xl/worksheets/sheet1.xml\"/><Relationship Id=\"rId2\" Target=\"worksheets/missing.xml\"/></Relationships>";
        let slash_zip = make_stored_zip(&[
            ("xl/workbook.xml", slash_wb),
            ("xl/_rels/workbook.xml.rels", slash_rels),
            ("xl/worksheets/sheet1.xml", sheet1),
        ]);
        let mut zip = ZipReader::open(&slash_zip)?;
        let table = read_workbook(&mut zip, |_| false)?;
        assert_eq!(table.records, 9);

        // Oversized Word doc hits MAX_SCANNED_TEXT_LENGTH truncation across parts, and corrupt
        // deflated entries in Word / Excel produce warnings rather than failing the whole read.
        let big_para = format!(
            "<w:document><w:body><w:p><w:r><w:t>{}</w:t><w:tab/><w:br/></w:r></w:p></w:body></w:document>",
            "x".repeat(MAX_SCANNED_TEXT_LENGTH + 10)
        );
        let big_docx = make_stored_zip(&[
            ("word/document.xml", big_para.as_bytes()),
            (
                "word/footnotes.xml",
                b"<w:footnotes><w:p><w:t>skipped</w:t></w:p></w:footnotes>",
            ),
        ]);
        let mut zip = ZipReader::open(&big_docx)?;
        let doc = read_word_document(&mut zip)?;
        assert!(doc.is_partial);

        // Corrupt deflated entries (method=8 with invalid deflate payload) trigger read warnings.
        let make_corrupt_zip = |names: &[&str]| -> Vec<u8> {
            let mut out = Vec::new();
            for name in names {
                out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
                out.extend_from_slice(&20u16.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&8u16.to_le_bytes()); // DEFLATED
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&4u32.to_le_bytes()); // comp
                out.extend_from_slice(&4u32.to_le_bytes()); // uncomp
                out.extend_from_slice(&(name.len() as u16).to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
            out
        };
        let bad_word = make_corrupt_zip(&["word/document.xml"]);
        let mut zip = ZipReader::open(&bad_word)?;
        let doc = read_word_document(&mut zip)?;
        assert!(doc.warnings.iter().any(|w| w.contains("could not be read")));
        let bad_xlsx = make_corrupt_zip(&["xl/sharedStrings.xml", "xl/worksheets/sheet1.xml"]);
        let mut zip = ZipReader::open(&bad_xlsx)?;
        let table = read_workbook(&mut zip, |_| false)?;
        assert!(table.warnings.iter().any(|w| w.contains("shared strings")));
        assert!(table.warnings.iter().any(|w| w.contains("The sheet")));

        // R4-SANDBOX-003: parse_sheet bounds columns per row to MAX_SHEET_COLUMNS and avoids
        // unbounded shared-string cloning amplification.
        let mut wide_sheet = String::from("<worksheet><sheetData><row r=\"1\">");
        for col_idx in 0..(MAX_SHEET_COLUMNS + 50) {
            // Simple unique column labels like C0..C549 (letters only: A + col letters)
            let a = (b'A' + ((col_idx / 676) % 26) as u8) as char;
            let b = (b'A' + ((col_idx / 26) % 26) as u8) as char;
            let c = (b'A' + (col_idx % 26) as u8) as char;
            wide_sheet.push_str(&format!("<c r=\"{a}{b}{c}1\" t=\"s\"><v>0</v></c>"));
        }
        wide_sheet.push_str("</row></sheetData></worksheet>");
        let shared = vec!["X".repeat(2048)];
        let parsed = parse_sheet(&wide_sheet, &shared);
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.rows[0].len(), MAX_SHEET_COLUMNS);

        // R5-SANDBOX-002: oversized sheet names in workbook.xml are truncated to <= 256 UTF-16 code units.
        let huge_sheet_name = "S".repeat(4_096);
        let long_name_wb = format!(
            "<workbook><sheets><sheet name=\"{huge_sheet_name}\" r:id=\"rId1\"/></sheets></workbook>"
        );
        let long_name_zip = make_stored_zip(&[
            ("xl/workbook.xml", long_name_wb.as_bytes()),
            ("xl/_rels/workbook.xml.rels", slash_rels),
            ("xl/worksheets/sheet1.xml", sheet1),
        ]);
        let mut zip = ZipReader::open(&long_name_zip)?;
        let table = read_workbook(&mut zip, |_| false)?;
        assert!(!table.collector.fields().is_empty());
        assert!(table
            .collector
            .fields()
            .iter()
            .all(|field| field.path.as_js().len() <= 1024));
        assert!(table
            .collector
            .fields()
            .iter()
            .all(|field| !field.path.to_string().starts_with(&"S".repeat(300))));
        Ok(())
    }
}
