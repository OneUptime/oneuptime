//! What a database has otherwise than the schema says, for the tests that hold one against the
//! other.

use std::collections::{BTreeMap, BTreeSet};

/// Each column that only one of the two has, or that they have otherwise. Both name a column
/// `Table.column` and say what it is.
pub fn schema_differences(
    described: &BTreeMap<String, String>,
    stored: &BTreeMap<String, String>,
) -> Vec<String> {
    let columns: BTreeSet<&String> = described.keys().chain(stored.keys()).collect();
    let difference = |column: &String| match (described.get(column), stored.get(column)) {
        (Some(says), Some(has)) if says == has => None,
        (Some(says), Some(has)) => Some(format!(
            "{column} is {says} in the schema and {has} in the database"
        )),
        (Some(_), None) => Some(format!("the database has no {column}")),
        (None, _) => Some(format!("the schema has no {column}")),
    };
    columns.into_iter().filter_map(difference).collect()
}

#[cfg(test)]
mod tests {
    use super::schema_differences;
    use std::collections::BTreeMap;

    /// Columns, each with what it is.
    type Columns<'a> = &'a [(&'a str, &'a str)];

    #[test]
    fn a_column_that_the_two_do_not_share_is_named() {
        let columns = |columns: Columns| -> BTreeMap<String, String> {
            let owned = |(name, kind): &(&str, &str)| (name.to_string(), kind.to_string());
            columns.iter().map(owned).collect()
        };
        let schema = [
            ("Label._id", "uuid NOT NULL"),
            ("Label.name", "text"),
            ("Label.order", "integer"),
        ];
        let cases: [(Columns, &[&str]); 6] = [
            (&schema, &[]),
            (&schema[..2], &["the database has no Label.order"]),
            (
                &[schema[0], schema[1], schema[2], ("Label.color", "text")],
                &["the schema has no Label.color"],
            ),
            (
                &[schema[0], schema[1], ("Label.order", "bigint")],
                &["Label.order is integer in the schema and bigint in the database"],
            ),
            (
                &[schema[0], ("Label.name", "text NOT NULL"), schema[2]],
                &["Label.name is text in the schema and text NOT NULL in the database"],
            ),
            // One that has another name is missing under its own.
            (
                &[schema[0], ("Label.Name", "text"), schema[2]],
                &[
                    "the schema has no Label.Name",
                    "the database has no Label.name",
                ],
            ),
        ];
        for (stored, expected) in cases {
            let found = schema_differences(&columns(&schema), &columns(stored));
            assert_eq!(found, expected, "{stored:?}");
        }
    }
}
