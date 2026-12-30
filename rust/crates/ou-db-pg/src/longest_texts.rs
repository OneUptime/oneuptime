//! How many characters a column takes. A longer text is refused before it is written, with the
//! name of its column (`DatabaseService.checkMaxLengthOfFields`, `assertFitsBeforeEncrypted`).

use crate::metadata::find_table;
use crate::query::unwrap_typed_wire_scalar;
use crate::{DbError, InteractionProps, PgRow};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::Value;

/// The most characters a text of `column_type` may have (`getMaxLengthFromTableColumnType`).
fn longest_of_type(column_type: &str) -> Option<usize> {
    match column_type {
        "One Time Password" => Some(8),
        "Color" => Some(10),
        "Version" | "Phone" => Some(30),
        "Name" => Some(50),
        "Slug" | "Email" | "Domain" | "Short URL" | "Text" => Some(100),
        "Hashed String" => Some(255),
        "Description" | "Long Text" | "Password" => Some(500),
        _ => None,
    }
}

/// The most characters `column` takes. OneUptime's own writes are held only to what the database
/// itself holds, so that no longer text it keeps today is lost.
fn longest_in(column: &PgColumnDescriptor, is_own_write: bool) -> Option<usize> {
    // What is stored of a hashed value is as long whatever its length.
    if column.hashed {
        return None;
    }
    // The database holds an encrypted value's ciphertext, which is longer than the value.
    let of_database = (column.length.filter(|_| !column.encrypted))
        .and_then(|length| length.parse::<usize>().ok());
    let of_type = (column.column_type.filter(|_| !is_own_write)).and_then(longest_of_type);
    of_database.into_iter().chain(of_type).min()
}

/// Whether `text` has more than `longest` characters, counted as the database counts them.
fn is_longer(text: &str, longest: usize) -> bool {
    text.len() > longest && text.chars().count() > longest
}

fn too_long(column: &PgColumnDescriptor, longest: usize) -> DbError {
    let name = column.name;
    DbError::BadData(if column.encrypted {
        format!(
            "The value of {name} can be at most {longest} characters long. Shorten it and try again."
        )
    } else {
        format!("{name} length cannot be more than {longest} characters")
    })
}

/// Refuses `row`, what a create or an update writes to `table` before anything of it is
/// encrypted, when a text in it is longer than its column takes. Of several, the first the model
/// declares is named.
pub(crate) fn refuse_longer_texts(
    table: &PgTableDescriptor,
    row: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let longer = row.iter().filter_map(|(name, value)| {
        let column = table.find_column(name)?;
        let longest = longest_in(column, props.is_root)?;
        let is_refused = match value {
            Value::String(text) => is_longer(text, longest),
            Value::Object(_) => unwrap_typed_wire_scalar(value)
                .is_ok_and(|value| value.as_str().is_some_and(|text| is_longer(text, longest))),
            _ => false,
        };
        is_refused.then_some((column, longest))
    });
    let declared = |name: &str| table.field_order().iter().position(|field| *field == name);
    match longer.min_by_key(|(column, _)| declared(column.name)) {
        Some((column, longest)) => Err(too_long(column, longest)),
        None => Ok(()),
    }
}

/// Refuses `text` for `column` of `table` when it is longer than the column takes: for a write
/// with SQL of its own.
pub fn check_text_length(table: &str, column: &str, text: &str) -> Result<(), DbError> {
    let descriptor = find_table(table)
        .and_then(|table| table.find_column(column))
        .ok_or_else(|| {
            DbError::Database(format!("{table}.{column} is not a column OneUptime has."))
        })?;
    match longest_in(descriptor, false) {
        Some(longest) if is_longer(text, longest) => Err(too_long(descriptor, longest)),
        _ => Ok(()),
    }
}

/// Cuts the texts of `row` to what the database holds, for a write nobody is there to be told
/// about (`truncateStringColumnsToMaxLength`): a text cut short is better than the whole write
/// lost. A secret is never cut: what is left of it would not read back.
pub(crate) fn cut_longer_texts(table: &PgTableDescriptor, row: &mut PgRow) {
    for (name, value) in row.iter_mut() {
        let Some(column) = table.find_column(name).filter(|column| !column.encrypted) else {
            continue;
        };
        let (Some(longest), Value::String(text)) = (longest_in(column, true), value) else {
            continue;
        };
        if let Some((end, _)) = text.char_indices().nth(longest) {
            text.truncate(end);
        }
    }
}
