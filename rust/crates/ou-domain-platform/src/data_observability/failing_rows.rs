//! A sample of the rows a check found failing, masked (Node's
//! `Types/DataObservability/DataCheckFailingRows.ts` at `9d77202ce4e`).
//!
//! Knowing how many rows fail says something is wrong; seeing a few says what. A project can
//! choose to keep them: off until it does, deleted when it stops. Every value of a column that
//! holds sensitive data, by what Data Security's scans found in it or else by its name, is masked
//! where the row is read, so what leaves the database is already masked; the server masks again
//! with what it knows when it keeps them.

use crate::data_observability::personal_data_columns::data_type_of_column_name;
use ou_data_classifier::masking::mask_value;
use ou_database_agent::check_types::MAX_FAILING_ROWS;
use ou_database_agent::js::{utf16_len, utf16_prefix};
use ou_database_agent::rows::{storable_text, Row};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The longest value kept of a failing row (`MAX_FAILING_ROW_VALUE_LENGTH`).
pub const MAX_FAILING_ROW_VALUE_LENGTH: usize = 200;

/// The most columns kept of a failing row (`MAX_FAILING_ROW_COLUMNS`).
pub const MAX_FAILING_ROW_COLUMNS: usize = 30;

/// The longest name of a column a report's failing row keeps.
const MAX_FAILING_ROW_COLUMN_LENGTH: usize = 240;

/// The columns known to hold sensitive data, lower-cased, and the type each one's values are
/// masked as (`MaskedColumns`).
pub type MaskedColumns = HashMap<String, String>;

/// The type a column's values are masked as (`getMaskType`): what the scans found in it, else
/// what its name says it holds.
fn mask_type(column: &str, masked: &MaskedColumns) -> Option<String> {
    if let Some(known) = masked.get(&column.to_lowercase()) {
        return Some(known.clone());
    }
    data_type_of_column_name(column).map(|info| info.id.to_string())
}

/// One failing row of `cells` - each column's value as text, in the order the row has them -
/// bounded and masked.
fn masked_row<'a>(
    cells: impl Iterator<Item = (&'a str, String)>,
    masked: &MaskedColumns,
) -> Map<String, Value> {
    cells
        .take(MAX_FAILING_ROW_COLUMNS)
        .map(|(column, text)| {
            let cell = storable_text(utf16_prefix(&text, MAX_FAILING_ROW_VALUE_LENGTH));
            let value = match mask_type(column, masked) {
                Some(data_type) if !cell.is_empty() => mask_value(&data_type, &cell),
                _ => cell,
            };
            (storable_text(column), Value::String(value))
        })
        .collect()
}

/// `maskFailingRows` of the rows a check's sample read: at most [`MAX_FAILING_ROWS`], each value
/// as JavaScript writes it - nothing for NULL, a time in ISO - bounded and masked.
pub fn mask_read_rows(rows: &[Row], masked: &MaskedColumns) -> Vec<Map<String, Value>> {
    rows.iter()
        .take(MAX_FAILING_ROWS)
        .map(|row| {
            masked_row(
                row.cells
                    .iter()
                    .map(|(column, cell)| (column.as_str(), cell.as_text().unwrap_or_default())),
                masked,
            )
        })
        .collect()
}

/// `maskFailingRows` of rows a collection brought, as the server keeps them: masked again by
/// what it knows - their columns' names.
pub fn mask_failing_rows(
    rows: &[Map<String, Value>],
    masked: &MaskedColumns,
) -> Vec<Map<String, Value>> {
    rows.iter()
        .take(MAX_FAILING_ROWS)
        .map(|row| {
            masked_row(
                row.iter().map(|(column, value)| {
                    let text = match value {
                        Value::Null => String::new(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (column.as_str(), text)
                }),
                masked,
            )
        })
        .collect()
}

/// `readFailingRows`: what a report says of a check's failing rows, read strictly - bounded text
/// and nothing else.
pub fn read_failing_rows(rows: &[Value]) -> Vec<Map<String, Value>> {
    rows.iter()
        .take(MAX_FAILING_ROWS)
        .filter_map(Value::as_object)
        .map(|row| {
            row.iter()
                .take(MAX_FAILING_ROW_COLUMNS)
                .filter(|(column, _)| utf16_len(column) <= MAX_FAILING_ROW_COLUMN_LENGTH)
                .filter_map(|(column, cell)| {
                    let cell = utf16_prefix(cell.as_str()?, MAX_FAILING_ROW_VALUE_LENGTH);
                    Some((column.clone(), Value::from(cell)))
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_database_agent::rows::Cell;

    fn row(cells: &[(&str, Cell)]) -> Row {
        Row {
            cells: cells
                .iter()
                .map(|(column, cell)| ((*column).to_string(), cell.clone()))
                .collect(),
        }
    }

    #[test]
    fn a_column_the_scans_found_or_whose_name_says_so_is_masked_and_nothing_else() {
        let masked: MaskedColumns = [("tax_ref".to_string(), "us-ssn".to_string())]
            .into_iter()
            .collect();
        let rows = mask_read_rows(
            &[row(&[
                ("id", Cell::Int(7)),
                ("email", Cell::Text("jane@example.com".to_string())),
                ("Tax_Ref", Cell::Text("123-45-6789".to_string())),
                ("note", Cell::Null),
            ])],
            &masked,
        );
        assert_eq!(rows.len(), 1);
        let first = &rows[0];
        assert_eq!(first["id"], "7");
        assert_eq!(
            first["email"],
            mask_value("email-address", "jane@example.com")
        );
        assert_ne!(first["email"], "jane@example.com");
        assert_eq!(first["Tax_Ref"], mask_value("us-ssn", "123-45-6789"));
        // Nothing to mask in a NULL: it is kept empty.
        assert_eq!(first["note"], "");
    }

    #[test]
    fn a_sample_is_bounded_in_rows_columns_and_value_length() {
        let wide: Vec<(String, Cell)> = (0..40)
            .map(|index| (format!("c{index:02}"), Cell::Text("x".repeat(500))))
            .collect();
        let rows: Vec<Row> = (0..30)
            .map(|_| Row {
                cells: wide.clone(),
            })
            .collect();
        let sample = mask_read_rows(&rows, &MaskedColumns::new());
        assert_eq!(sample.len(), MAX_FAILING_ROWS);
        assert_eq!(sample[0].len(), MAX_FAILING_ROW_COLUMNS);
        assert!(sample[0].contains_key("c00") && !sample[0].contains_key("c30"));
        assert_eq!(
            sample[0]["c00"].as_str().map(str::len),
            Some(MAX_FAILING_ROW_VALUE_LENGTH)
        );
    }

    #[test]
    fn rows_a_collection_brought_are_masked_again_by_their_columns_names() {
        let brought: Map<String, Value> = serde_json::from_value(serde_json::json!({
            "email": "jane@example.com",
            "count": 3,
            "note": null,
        }))
        .unwrap_or_default();
        let kept = mask_failing_rows(&[brought], &MaskedColumns::new());
        assert_eq!(
            kept[0]["email"],
            mask_value("email-address", "jane@example.com")
        );
        assert_eq!(kept[0]["count"], "3");
        assert_eq!(kept[0]["note"], "");
    }

    #[test]
    fn a_kept_row_has_no_zero_character() {
        let kept = mask_read_rows(
            &[row(&[
                ("note", Cell::Text("cut\0off".to_string())),
                ("size\0", Cell::Bytes(vec![0, 7])),
            ])],
            &MaskedColumns::new(),
        );
        let expected = serde_json::json!([{ "note": "cut\u{FFFD}off", "size\u{FFFD}": "0x0007" }]);
        assert_eq!(serde_json::json!(kept), expected);
    }
}
