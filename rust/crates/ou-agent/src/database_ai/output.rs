//! What a `db` command prints (Node's `Executors/Database/DatabaseOutput.ts`). The diagnostics
//! describe their answer as sections - a table, name/value fields, one record per row, raw text
//! or a JSON document - and this module renders them, the same way for every engine:
//!
//! - a table: UPPERCASE headers, columns aligned with three spaces, the LAST column unpadded and
//!   uncut up to [`MAX_LAST_CELL_CHARS`]. Query text is always the last column: the redactor
//!   normalizes a statement from where it starts to the end of its line, so nothing after it can
//!   be masked by accident, and nothing in it can escape;
//! - query text is normalized here already (every string and number literal becomes `?`),
//!   before it is cut or joined onto one line, and then once more by the output redactor - so a
//!   statement that does not start with a keyword (a comment, "autovacuum: ...") is masked too;
//! - every value is one line: control characters become spaces, NUL never survives, long values
//!   are cut with "...".
//!
//! Node could also print the sections as one JSON document, for an operation that took
//! `--format json`; no operation of the catalog takes it, so every command prints text.

use super::value::{
    js_json, js_to_fixed, js_trim, js_trim_end, pad_end, utf16_len, utf16_prefix, Obj, Val,
};
use ou_command_redaction::database::redact_database_query_text;

/// How a cell's value prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Text,
    /// Statement text: normalized, its literals `?`.
    Query,
    /// A document, printed as compact JSON.
    Json,
}

/// One column of a table or of records.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputColumn {
    /// The row's key.
    pub key: String,
    /// The header; the key when absent (uppercased in a table).
    pub header: Option<String>,
    pub kind: CellKind,
}

/// A column printed as text under its key.
pub fn col(key: &str) -> OutputColumn {
    OutputColumn {
        key: key.to_string(),
        header: None,
        kind: CellKind::Text,
    }
}

/// A column printed as text under `header`.
pub fn col_as(key: &str, header: &str) -> OutputColumn {
    OutputColumn {
        key: key.to_string(),
        header: Some(header.to_string()),
        kind: CellKind::Text,
    }
}

/// A column of statement text.
pub fn query_col(key: &str) -> OutputColumn {
    OutputColumn {
        kind: CellKind::Query,
        ..col(key)
    }
}

/// A column of documents.
pub fn json_col(key: &str) -> OutputColumn {
    OutputColumn {
        kind: CellKind::Json,
        ..col(key)
    }
}

impl OutputColumn {
    /// The column under another header.
    pub fn headed(mut self, header: &str) -> Self {
        self.header = Some(header.to_string());
        self
    }
}

/// One name and value of a fields section.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputField {
    pub name: String,
    pub value: Val,
    pub kind: CellKind,
}

/// A field printed as text.
pub fn field(name: &str, value: impl Into<Val>) -> OutputField {
    OutputField {
        name: name.to_string(),
        value: value.into(),
        kind: CellKind::Text,
    }
}

/// A field of statement text.
pub fn query_field(name: &str, value: impl Into<Val>) -> OutputField {
    OutputField {
        kind: CellKind::Query,
        ..field(name, value)
    }
}

/// One section of what a command prints.
#[derive(Debug, Clone, PartialEq)]
pub enum OutputSection {
    Table {
        title: Option<String>,
        columns: Vec<OutputColumn>,
        rows: Vec<Obj>,
        /// Printed instead of the table when there are no rows.
        empty_text: Option<String>,
    },
    Records {
        title: Option<String>,
        columns: Vec<OutputColumn>,
        rows: Vec<Obj>,
        empty_text: Option<String>,
    },
    Fields {
        title: Option<String>,
        fields: Vec<OutputField>,
    },
    Text {
        title: Option<String>,
        text: String,
    },
    Json {
        title: Option<String>,
        value: Val,
    },
    Note {
        text: String,
    },
}

/// A table without a title.
pub fn table(
    columns: Vec<OutputColumn>,
    rows: Vec<Obj>,
    empty_text: Option<&str>,
) -> OutputSection {
    OutputSection::Table {
        title: None,
        columns,
        rows,
        empty_text: empty_text.map(str::to_string),
    }
}

/// A table under `title`.
pub fn titled_table(
    title: &str,
    columns: Vec<OutputColumn>,
    rows: Vec<Obj>,
    empty_text: Option<&str>,
) -> OutputSection {
    OutputSection::Table {
        title: Some(title.to_string()),
        columns,
        rows,
        empty_text: empty_text.map(str::to_string),
    }
}

/// Records under `title`.
pub fn records(
    title: &str,
    columns: Vec<OutputColumn>,
    rows: Vec<Obj>,
    empty_text: Option<&str>,
) -> OutputSection {
    OutputSection::Records {
        title: Some(title.to_string()),
        columns,
        rows,
        empty_text: empty_text.map(str::to_string),
    }
}

/// Fields without a title.
pub fn fields(fields: Vec<OutputField>) -> OutputSection {
    OutputSection::Fields {
        title: None,
        fields,
    }
}

/// Fields under `title`.
pub fn titled_fields(title: &str, fields: Vec<OutputField>) -> OutputSection {
    OutputSection::Fields {
        title: Some(title.to_string()),
        fields,
    }
}

/// A note.
pub fn note(text: impl Into<String>) -> OutputSection {
    OutputSection::Note { text: text.into() }
}

/// Every cell but the last of a table row: kept short so columns stay readable.
pub const MAX_CELL_CHARS: usize = 64;
/// The last cell of a table row, a field's or a record's value.
pub const MAX_LAST_CELL_CHARS: usize = 1_000;
/// A text section, or a JSON document (the output cap still applies after).
pub const MAX_TEXT_SECTION_CHARS: usize = 200_000;

const COLUMN_GAP: &str = "   ";
const EMPTY_CELL: &str = "-";
const ELLIPSIS: &str = "...";

fn cut(text: &str, max_chars: usize) -> String {
    if utf16_len(text) > max_chars {
        format!(
            "{}{ELLIPSIS}",
            utf16_prefix(text, max_chars.saturating_sub(ELLIPSIS.len()))
        )
    } else {
        text.to_string()
    }
}

/// `normalizeQueryText`: literals become `?`, as pg_stat_statements prints them.
pub fn normalize_query_text(value: &Val) -> String {
    let text = value.text();
    if text.is_empty() {
        return String::new();
    }
    redact_database_query_text(&text)
}

/// `formatCell`: one cell as one line - normalized (query), flattened, cut.
pub fn format_cell(value: &Val, kind: CellKind, max_chars: usize) -> String {
    if matches!(value, Val::Null) || value.as_str() == Some("") {
        return EMPTY_CELL.to_string();
    }
    let text = match kind {
        CellKind::Query => normalize_query_text(value),
        _ => value.text(),
    };
    // Control characters become spaces, every run of white space one space.
    let mut flat = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        let space = c <= '\u{1f}' || c == '\u{7f}' || super::value::is_js_space(c);
        if space {
            if !in_space {
                flat.push(' ');
            }
            in_space = true;
        } else {
            flat.push(c);
            in_space = false;
        }
    }
    let flat = js_trim(&flat);
    if flat.is_empty() {
        EMPTY_CELL.to_string()
    } else {
        cut(flat, max_chars)
    }
}

fn header_of(column: &OutputColumn) -> String {
    column
        .header
        .as_deref()
        .unwrap_or(&column.key)
        .to_uppercase()
}

fn render_table(columns: &[OutputColumn], rows: &[Obj]) -> String {
    let last = columns.len().saturating_sub(1);
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    format_cell(
                        &row.at(&column.key),
                        column.kind,
                        if index == last {
                            MAX_LAST_CELL_CHARS
                        } else {
                            MAX_CELL_CHARS
                        },
                    )
                })
                .collect()
        })
        .collect();
    let headers: Vec<String> = columns.iter().map(header_of).collect();
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            cells
                .iter()
                .map(|line| line.get(index).map_or(0, |cell| utf16_len(cell)))
                .fold(utf16_len(header), usize::max)
        })
        .collect();
    let render_line = |line: &[String]| -> String {
        let count = line.len();
        let joined = line
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                if index + 1 == count {
                    cell.clone()
                } else {
                    pad_end(cell, widths.get(index).copied().unwrap_or(0))
                }
            })
            .collect::<Vec<_>>()
            .join(COLUMN_GAP);
        js_trim_end(&joined).to_string()
    };
    std::iter::once(render_line(&headers))
        .chain(cells.iter().map(|line| render_line(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_fields(fields: &[OutputField]) -> String {
    let width = fields
        .iter()
        .map(|field| utf16_len(&field.name) + 1)
        .max()
        .unwrap_or(0);
    fields
        .iter()
        .map(|field| {
            format!(
                "{} {}",
                pad_end(&format!("{}:", field.name), width),
                format_cell(&field.value, field.kind, MAX_LAST_CELL_CHARS)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_records(columns: &[OutputColumn], rows: &[Obj]) -> String {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let fields: Vec<OutputField> = columns
                .iter()
                .map(|column| OutputField {
                    name: format!("  {}", column.header.as_deref().unwrap_or(&column.key)),
                    value: row.at(&column.key),
                    kind: column.kind,
                })
                .collect();
            format!("[{}]\n{}", index + 1, render_fields(&fields))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A text section: its lines kept, control characters (but tabs and newlines) dropped.
fn render_text(text: &str) -> String {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let kept: String = unified
        .chars()
        .filter(|c| !(matches!(*c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}')))
        .collect();
    js_trim_end(&cut(&kept, MAX_TEXT_SECTION_CHARS)).to_string()
}

fn render_section_body(section: &OutputSection) -> String {
    match section {
        OutputSection::Table {
            columns,
            rows,
            empty_text,
            ..
        } => {
            if rows.is_empty() {
                empty_text
                    .clone()
                    .unwrap_or_else(|| "(no rows)".to_string())
            } else {
                render_table(columns, rows)
            }
        }
        OutputSection::Records {
            columns,
            rows,
            empty_text,
            ..
        } => {
            if rows.is_empty() {
                empty_text
                    .clone()
                    .unwrap_or_else(|| "(no rows)".to_string())
            } else {
                render_records(columns, rows)
            }
        }
        OutputSection::Fields { fields, .. } => render_fields(fields),
        OutputSection::Text { text, .. } => {
            let body = render_text(text);
            if body.is_empty() {
                "(empty)".to_string()
            } else {
                body
            }
        }
        OutputSection::Json { value, .. } => render_text(&js_json(value, Some(2))),
        OutputSection::Note { text } => render_text(text),
    }
}

/// `renderSectionsAsText`: each section under its title, one blank line apart.
pub fn render_sections(sections: &[OutputSection]) -> String {
    sections
        .iter()
        .map(|section| {
            let body = render_section_body(section);
            let title = match section {
                OutputSection::Table { title, .. }
                | OutputSection::Records { title, .. }
                | OutputSection::Fields { title, .. }
                | OutputSection::Text { title, .. }
                | OutputSection::Json { title, .. } => title.as_deref(),
                OutputSection::Note { .. } => None,
            };
            match title {
                Some(title) if !title.is_empty() => format!("{title}:\n{body}"),
                _ => body,
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `limitRows`: the first `limit` rows, and a note when the query found more (every listing
/// asks its server for `limit + 1` rows to know).
pub fn limit_rows<T>(mut rows: Vec<T>, limit: u64, hint: &str) -> (Vec<T>, Option<OutputSection>) {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    if rows.len() <= limit {
        return (rows, None);
    }
    rows.truncate(limit);
    (
        rows,
        Some(note(format!(
            "Showing the first {limit} rows; there are more. {hint}"
        ))),
    )
}

/// `formatBytes`: a byte count as people read it ("1.5 GiB"); "" for a non-number.
pub fn format_bytes(value: &Val) -> String {
    let bytes = match value {
        Val::Num(number) => *number,
        Val::Str(text) if !js_trim(text).is_empty() => {
            ou_database_agent::js::js_string_to_number(text)
        }
        _ => f64::NAN,
    };
    if !bytes.is_finite() || bytes < 0.0 {
        return String::new();
    }
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut size = bytes;
    let mut unit = 0usize;
    while size >= 1024.0 && unit < units.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!(
            "{} {}",
            super::value::js_number_text(super::value::js_round(size)),
            units[0]
        )
    } else {
        format!("{} {}", js_to_fixed(size, 1), units[unit])
    }
}

/// `mongoCommandShape`: a MongoDB command document as a query shape - every key kept, the
/// command name's own value kept (the collection), every other value replaced by "?": a
/// filter's values are customers' data, the way a SQL literal is.
pub fn mongo_command_shape(command: &Val, depth: usize) -> Val {
    if depth > 12 {
        return Val::Str("?".to_string());
    }
    match command {
        Val::Arr(items) => Val::Arr(
            items
                .iter()
                .map(|item| mongo_command_shape(item, depth + 1))
                .collect(),
        ),
        Val::Obj(object) => Val::Obj(
            object
                .entries()
                .iter()
                .enumerate()
                .map(|(index, (key, value))| {
                    if depth == 0 && (index == 0 || key == "$db") && matches!(value, Val::Str(_)) {
                        // The command's target (find: "orders") and its database.
                        (key.clone(), value.clone())
                    } else {
                        (key.clone(), mongo_command_shape(value, depth + 1))
                    }
                })
                .collect(),
        ),
        Val::Null => Val::Null,
        _ => Val::Str("?".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, Val)]) -> Obj {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn a_table_is_aligned_with_its_query_text_last_and_normalized() {
        let rows = vec![
            row(&[
                ("pid", Val::Num(4242.0)),
                ("state", "active".into()),
                (
                    "query",
                    "SELECT * FROM cards WHERE number = '4111111111111111'\n  AND cvv = 123".into(),
                ),
            ]),
            row(&[
                ("pid", Val::Num(7.0)),
                ("state", "".into()),
                ("query", Val::Null),
            ]),
        ];
        let rendered = render_sections(&[table(
            vec![col("pid"), col("state"), query_col("query")],
            rows,
            None,
        )]);
        assert_eq!(
            rendered,
            "PID    STATE    QUERY\n4242   active   SELECT * FROM cards WHERE number = '?' AND cvv = ?\n7      -        -"
        );
        assert!(!rendered.contains("4111"));
    }

    #[test]
    fn fields_records_notes_and_text_render_as_node_rendered_them() {
        let rendered = render_sections(&[
            fields(vec![
                field("status", "ok"),
                field("in_recovery", Val::Bool(false)),
            ]),
            records(
                "Blocked",
                vec![col("blocked_pid"), col_as("database_name", "database")],
                vec![row(&[
                    ("blocked_pid", Val::Num(1.0)),
                    ("database_name", "app".into()),
                ])],
                None,
            ),
            note("Showing the first 1 rows; there are more. "),
            OutputSection::Text {
                title: Some("report".into()),
                text: "a\r\nb\u{1}\tc\n\n".into(),
            },
            table(vec![col("a")], vec![], Some("Nothing.")),
        ]);
        assert_eq!(
            rendered,
            "status:      ok\nin_recovery: false\n\nBlocked:\n[1]\n  blocked_pid: 1\n  database:    app\n\nShowing the first 1 rows; there are more.\n\nreport:\na\nb\tc\n\nNothing."
        );
    }

    #[test]
    fn long_cells_are_cut_and_bytes_read_as_people_read_them() {
        let long = "x".repeat(100);
        assert_eq!(
            format_cell(&Val::Str(long), CellKind::Text, 10),
            "xxxxxxx..."
        );
        assert_eq!(
            format_cell(&Val::Str(" a \n\u{0} b ".into()), CellKind::Text, 64),
            "a b"
        );
        assert_eq!(format_bytes(&Val::Num(1280.0)), "1.3 KiB");
        assert_eq!(format_bytes(&Val::Str("1073741824".into())), "1.0 GiB");
        assert_eq!(format_bytes(&Val::Num(512.0)), "512 B");
        assert_eq!(format_bytes(&Val::Null), "");
        assert_eq!(format_bytes(&Val::Num(-1.0)), "");
        let (rows, more) = limit_rows(vec![1, 2, 3], 2, "Raise --limit.");
        assert_eq!(rows, vec![1, 2]);
        assert_eq!(
            more,
            Some(note(
                "Showing the first 2 rows; there are more. Raise --limit."
            ))
        );
    }

    #[test]
    fn a_mongodb_command_keeps_its_shape_and_never_its_values() {
        let command = Val::Obj(row(&[
            ("find", "orders".into()),
            (
                "filter",
                Val::Obj(row(&[
                    ("card", "4111111111111111".into()),
                    ("n", Val::Num(5.0)),
                ])),
            ),
            ("$db", "shop".into()),
            ("list", Val::Arr(vec![Val::Bool(true), Val::Null])),
        ]));
        assert_eq!(
            js_json(&mongo_command_shape(&command, 0), None),
            r#"{"find":"orders","filter":{"card":"?","n":"?"},"$db":"shop","list":["?",null]}"#
        );
    }
}
