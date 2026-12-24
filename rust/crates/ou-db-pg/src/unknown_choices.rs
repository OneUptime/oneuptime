//! A field that has a list of choices takes the words of its list and no other.
//!
//! Nothing acts on a word nobody knows: a rule that holds one never runs, and no page shows it.
//! So a create or an update that gives a field such a word is refused with the words the field
//! takes, whether a person, an API key, Terraform, a workflow's step or an MCP client makes it.
//!
//! What it leaves alone:
//!
//! - What a record has: an edit form sends every field back, and Terraform the whole resource.
//! - `null` and an empty text: whether a field may go without a choice is its own matter.
//! - What OneUptime writes by itself, and what a table's hooks fill in: only what the caller sent
//!   is read, before the hooks run.
//! - A word that the hooks refuse in words of their own, or that they write as the list has it
//!   (`AWS` as `aws`): the refusal comes after them.

use crate::props::DbError;
use crate::query::{unwrap_typed_wire_scalar, ScopedQueryBranch};
use crate::{InteractionProps, PgRow, PgService, UpdateBy};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};

/// The most characters of a refused word that are said back.
const LONGEST_SAID_BACK: usize = 50;

/// The word `value` gives `column`, when the column has a list of choices and it is none of them.
fn unknown_choice(column: &PgColumnDescriptor, value: &Value) -> Option<String> {
    let choices = column.values_it_takes();
    if choices.is_empty() {
        return None;
    }
    let word = match unwrap_typed_wire_scalar(value).ok()? {
        Value::Null => return None,
        Value::String(word) => word,
        other => other.to_string(),
    };
    (!word.is_empty() && !choices.contains(&word.as_str())).then_some(word)
}

/// The columns that `data`, as the caller sent it, gives a word outside their list, in the
/// model's order. OneUptime's own writes are held to no list.
pub(crate) fn unknown_choices_sent(
    table: &PgTableDescriptor,
    data: &PgRow,
    props: &InteractionProps,
) -> Vec<&'static PgColumnDescriptor> {
    if props.is_root {
        return Vec::new();
    }
    let mut columns: Vec<&'static PgColumnDescriptor> = data
        .iter()
        .filter_map(|(name, value)| {
            let column = table.find_column(name)?;
            unknown_choice(column, value).map(|_| column)
        })
        .collect();
    columns
        .sort_by_key(|column| (table.field_order().iter()).position(|name| *name == column.name));
    columns
}

/// Refuses `data`, as the hooks leave it, when it still gives one of `columns` a word outside its
/// list. Of several, the first is named.
pub(crate) fn refuse_unknown_choices(
    columns: &[&'static PgColumnDescriptor],
    data: &PgRow,
) -> Result<(), DbError> {
    let unknown = columns.iter().find_map(|column| {
        let word = unknown_choice(column, data.get(column.name)?)?;
        Some(refusal(column, &word))
    });
    unknown.map_or(Ok(()), Err)
}

/// `"Sugest" is not a value of executionMode. Use one of: Suggest, FullAuto.`
fn refusal(column: &PgColumnDescriptor, word: &str) -> DbError {
    let mut said: String = word.chars().take(LONGEST_SAID_BACK).collect();
    if said.len() < word.len() {
        said.push_str("...");
    }
    let choices: Vec<&str> = (column.values_it_takes().iter().copied())
        .filter(|choice| !choice.is_empty())
        .collect();
    let one_of = if choices.len() == 1 { "" } else { "one of: " };
    DbError::BadData(format!(
        "\"{said}\" is not a value of {}. Use {one_of}{}.",
        column.name,
        choices.join(", ")
    ))
}

impl PgService {
    /// [`refuse_unknown_choices`] for an update of the rows `branches` reach. A word that all of
    /// them have already may stay: their other settings can be changed, also by a client that
    /// sends every field.
    pub(crate) async fn refuse_new_unknown_choices(
        &self,
        table: &'static PgTableDescriptor,
        columns: &[&'static PgColumnDescriptor],
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<(), DbError> {
        if refuse_unknown_choices(columns, &update_by.data).is_ok() {
            return Ok(());
        }
        let select: Map<String, Value> = (columns.iter())
            .map(|column| (column.name.to_string(), Value::Bool(true)))
            .collect();
        let rows = self
            .rows_an_update_writes(table, update_by, branches, &select)
            .await?;
        let word_in = |row: &PgRow, column: &PgColumnDescriptor| {
            row.get(column.name)
                .and_then(|value| unknown_choice(column, value))
        };
        let new: Vec<&'static PgColumnDescriptor> = (columns.iter().copied())
            .filter(|column| {
                let word = word_in(&update_by.data, column);
                rows.iter().any(|row| word_in(row, column) != word)
            })
            .collect();
        refuse_unknown_choices(&new, &update_by.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use serde_json::json;

    /// What a create or an update of `table` with `sent` is refused with, by whom `props` are.
    fn answer(table: &str, sent: &Value, props: &InteractionProps) -> Option<String> {
        let (table, sent) = find_table(table).zip(sent.as_object())?;
        let columns = unknown_choices_sent(table, sent, props);
        let refused = refuse_unknown_choices(&columns, sent).err()?;
        Some(refused.to_string())
    }

    #[test]
    fn a_word_outside_the_list_is_refused_with_the_field_and_its_words() {
        let person =
            InteractionProps::for_user("44444444-4444-4444-8444-444444444444", None::<&str>);
        let mode = "is not a value of executionMode. Use one of: Suggest, FullAuto.";
        let long = "x".repeat(60);
        for (table, sent, refusal) in [
            ("AutoRemediationRule", json!({"executionMode": "FullAuto"}), None),
            (
                "AutoRemediationRule",
                json!({"executionMode": "Sugest"}),
                Some(format!("\"Sugest\" {mode}")),
            ),
            // The list's words as they are written, and nothing about them.
            (
                "AutoRemediationRule",
                json!({"executionMode": "fullauto"}),
                Some(format!("\"fullauto\" {mode}")),
            ),
            (
                "AutoRemediationRule",
                json!({"executionMode": " "}),
                Some(format!("\" \" {mode}")),
            ),
            // However it is sent.
            (
                "AutoRemediationRule",
                json!({"executionMode": {"_type": "Name", "value": "Sugest"}}),
                Some(format!("\"Sugest\" {mode}")),
            ),
            (
                "AutoRemediationRule",
                json!({"executionMode": 5}),
                Some(format!("\"5\" {mode}")),
            ),
            (
                "AutoRemediationRule",
                json!({"executionMode": long}),
                Some(format!("\"{}...\" {mode}", "x".repeat(50))),
            ),
            // No choice is no word.
            ("AutoRemediationRule", json!({"executionMode": null}), None),
            ("AutoRemediationRule", json!({"executionMode": ""}), None),
            // A field without a list, and one its table does not have.
            ("AutoRemediationRule", json!({"name": "Sugest"}), None),
            ("Label", json!({"executionMode": "Sugest"}), None),
            // Of several, the first of the model.
            (
                "CloudCostReport",
                json!({"period": "Never", "scope": "Everything"}),
                Some(
                    "\"Everything\" is not a value of scope. Use one of: AllAccounts, Account, CostGroup, CostView."
                        .to_string(),
                ),
            ),
            // A list of one.
            (
                "NetworkControllerConnection",
                json!({"provider": "aruba"}),
                Some("\"aruba\" is not a value of provider. Use meraki.".to_string()),
            ),
        ] {
            assert_eq!(answer(table, &sent, &person), refusal, "{table} {sent}");
            assert_eq!(
                answer(table, &sent, &InteractionProps::root()),
                None,
                "OneUptime's own {table} {sent}"
            );
        }
        // The words of the column's type.
        let kind = answer(
            "MonitorTemplate",
            &json!({"monitorType": "Webpage"}),
            &person,
        );
        let kind = kind.unwrap_or_default();
        assert!(
            kind.starts_with(
                "\"Webpage\" is not a value of monitorType. Use one of: Manual, Website"
            ),
            "{kind}"
        );
    }
}
