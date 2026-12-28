//! A renamed custom field in the saved views of its lists (`renameCustomFieldInSavedView`).
//!
//! A view keeps the ids of its columns, the chips it filters by, and the list's own filters. Each
//! names a custom field by its name, so a view that kept the old one would lose the column and
//! the filter without a word.

use super::Renamed;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

/// What the id of a custom field's column starts with (`CUSTOM_FIELD_COLUMN_ID_PREFIX`).
const COLUMN_PREFIX: &str = "customFields.";

/// What the key of a custom field's chip starts with (`CUSTOM_FIELD_FACET_KEY_PREFIX`).
pub(super) const CHIP_PREFIX: &str = "customField:";

/// A saved view as it is stored: its id, columns, chips and filters.
type StoredView = (Uuid, Option<Value>, Option<Value>, Option<Value>);

/// The parts of a saved view that can name a custom field; none for what the view does not have,
/// or, once renamed, for what stays as it is.
#[derive(Debug, Default, PartialEq)]
struct ViewParts {
    columns: Option<Value>,
    facets: Option<Value>,
    query: Option<Value>,
}

impl ViewParts {
    /// The parts that change when the field `from` is called `to`, each as a whole.
    fn renamed(&self, from: &str, to: &str) -> Self {
        let columns = |key: &str| format!("{COLUMN_PREFIX}{key}");
        let chips = |key: &str| format!("{CHIP_PREFIX}{key}");
        let entries = |list: &Value| renamed_entry(list, &columns(from), &columns(to));
        let chip = |chosen: &Value| renamed_key(chosen, &chips(from), &chips(to));
        let filter = |filters: &Value| renamed_key(filters, from, to);
        Self {
            columns: changed_in(self.columns.as_ref(), &["order", "hidden"], entries),
            facets: changed_in(
                self.facets.as_ref(),
                &["facetSelections", "facetOperators"],
                chip,
            ),
            query: changed_in(self.query.as_ref(), &["customFields"], filter),
        }
    }
}

/// `part` with what `change` makes of its `keys`, or nothing where it changes none of them.
fn changed_in(
    part: Option<&Value>,
    keys: &[&str],
    change: impl Fn(&Value) -> Option<Value>,
) -> Option<Value> {
    let part = part?.as_object()?;
    let changes: Map<String, Value> = keys
        .iter()
        .filter_map(|key| Some((key.to_string(), change(part.get(*key)?)?)))
        .collect();
    if changes.is_empty() {
        return None;
    }
    let mut part = part.clone();
    part.extend(changes);
    Some(Value::Object(part))
}

/// `list` with its entry `from` called `to`, which it then has once; nothing without the entry.
fn renamed_entry(list: &Value, from: &str, to: &str) -> Option<Value> {
    let list = list.as_array()?;
    if !list.iter().any(|entry| entry == from) {
        return None;
    }
    let mut has_it = false;
    let mut renamed = Vec::with_capacity(list.len());
    for entry in list {
        if entry != from && entry != to {
            renamed.push(entry.clone());
        } else if !has_it {
            has_it = true;
            renamed.push(Value::from(to));
        }
    }
    Some(Value::Array(renamed))
}

/// `map` with its key `from` called `to`, over what `to` had; nothing without the key.
fn renamed_key(map: &Value, from: &str, to: &str) -> Option<Value> {
    let mut map = map.as_object()?.clone();
    let value = map.remove(from)?;
    map.insert(to.to_string(), value);
    Some(Value::Object(map))
}

/// Renames the field in the saved views of `lists` that name it. No view counts as changed by
/// anyone.
pub(super) async fn rename_field(
    connection: &mut PgConnection,
    lists: &[&str],
    renamed: Renamed<'_>,
) -> Result<(), sqlx::Error> {
    if lists.is_empty() {
        return Ok(());
    }
    let views: Vec<StoredView> = sqlx::query_as(
        r#"SELECT "_id", "columns", "facets", "query" FROM "TableView"
           WHERE "projectId" = $1 AND "tableId" = ANY($2) AND "deletedAt" IS NULL FOR NO KEY UPDATE"#,
    )
    .bind(renamed.project_id)
    .bind(lists)
    .fetch_all(&mut *connection)
    .await?;
    for (id, columns, facets, query) in views {
        let view = ViewParts {
            columns,
            facets,
            query,
        };
        let changed = view.renamed(renamed.from, renamed.to);
        if changed == ViewParts::default() {
            continue;
        }
        sqlx::query(
            r#"UPDATE "TableView" SET "columns" = COALESCE($2, "columns"),
                 "facets" = COALESCE($3, "facets"), "query" = COALESCE($4, "query")
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(changed.columns)
        .bind(changed.facets)
        .bind(changed.query)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(columns: Value, facets: Value, query: Value) -> ViewParts {
        let part = |part: Value| Some(part).filter(|part| !part.is_null());
        ViewParts {
            columns: part(columns),
            facets: part(facets),
            query: part(query),
        }
    }

    fn columns() -> Value {
        json!({
            "order": ["title", "customFields.Impact", "customFields.Region"],
            "hidden": ["customFields.Impact", "labels"],
        })
    }

    fn facets() -> Value {
        json!({
            "selectedOwnerKeys": ["user:abc"],
            "selectedLabelIds": ["label-1"],
            "ownerOperator": "is",
            "facetSelections": {
                "customField:Impact": ["High"],
                "customField:Region": ["East"],
                "currentIncidentState": ["state-1"],
            },
            "facetOperators": {
                "customField:Impact": "isNot",
                "currentIncidentState": "is",
            },
        })
    }

    #[test]
    fn a_view_keeps_the_column_the_chip_and_the_filter_of_a_renamed_field() {
        let query =
            json!({"title": "outage", "customFields": {"Impact": "High", "Region": "East"}});
        let renamed = view(columns(), facets(), query).renamed("Impact", "Business Impact");
        assert_eq!(
            renamed.columns,
            Some(json!({
                "order": ["title", "customFields.Business Impact", "customFields.Region"],
                "hidden": ["customFields.Business Impact", "labels"],
            }))
        );
        let mut expected = facets();
        expected["facetSelections"] = json!({
            "customField:Business Impact": ["High"],
            "customField:Region": ["East"],
            "currentIncidentState": ["state-1"],
        });
        expected["facetOperators"] = json!({
            "customField:Business Impact": "isNot",
            "currentIncidentState": "is",
        });
        assert_eq!(renamed.facets, Some(expected));
        assert_eq!(
            renamed.query,
            Some(json!({
                "title": "outage",
                "customFields": {"Business Impact": "High", "Region": "East"},
            }))
        );
    }

    #[test]
    fn the_renamed_field_goes_before_what_stood_under_the_new_name() {
        let stale = view(
            json!({"order": ["customFields.Severity", "customFields.Impact"], "hidden": []}),
            json!({"facetSelections": {
                "customField:Severity": ["stale"],
                "customField:Impact": ["High"],
            }}),
            Value::Null,
        );
        assert_eq!(
            stale.renamed("Impact", "Severity"),
            view(
                json!({"order": ["customFields.Severity"], "hidden": []}),
                json!({"facetSelections": {"customField:Severity": ["High"]}}),
                Value::Null,
            )
        );
    }

    #[test]
    fn a_view_that_does_not_name_the_field_stays_as_it_is() {
        for other in [
            view(columns(), facets(), json!({})),
            // Another field whose name holds the old one, and one that is not a custom field.
            view(
                json!({"order": ["customFields.Customer Tier", "Customer"], "hidden": ["Customer"]}),
                json!({"facetSelections": {"customField:Customer Tier": ["a"], "Customer": ["x"]}}),
                json!({"Customer": "x", "customFields": {"Customer Tier": "a"}}),
            ),
            view(
                json!({"order": "Customer"}),
                json!({"facetSelections": "Customer", "facetOperators": []}),
                json!({"customFields": ["Customer"]}),
            ),
            view(json!([]), json!("Customer"), json!(1)),
            ViewParts::default(),
        ] {
            assert_eq!(other.renamed("Customer", "Client"), ViewParts::default());
        }
    }
}
