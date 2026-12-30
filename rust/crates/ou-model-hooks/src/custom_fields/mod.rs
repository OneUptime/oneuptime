//! The kinds of custom field, and what follows when one of a kind, or one of its options, is
//! renamed.
//!
//! A value is kept under the name of its field: in `customFields` of the records the field is for,
//! and of their templates. The saved views of their lists name the field too, and so does a field
//! that copies its value from it. All of them change in the transaction that gives the field its
//! new name ([`rename`]), so a field never stands without its values. The value of a dropdown
//! field is the text of an option, which changes with the option in the same way
//! ([`option_renames`]).

pub mod dates;
pub mod dropdown_options;
mod option_renames;
mod rename;
mod saved_views;

use async_trait::async_trait;
use option_renames::{FollowOptions, OptionRenames};
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
pub(crate) use rename::Renamed;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The monitors' custom fields, whose values fields of other kinds can copy.
const MONITOR_FIELDS: &str = "MonitorCustomField";

/// A kind of custom field, and where its fields are known by their names.
#[derive(Debug)]
pub(crate) struct CustomFieldKind {
    /// The table of its fields.
    pub(crate) fields: &'static str,
    /// The tables that keep its values: the records, then their templates.
    pub(crate) values: &'static [&'static str],
    /// The lists (`TableView.tableId`) whose saved views can show its fields and filter by them.
    /// The Dashboard has the same list (`CustomFieldSavedViews.ts`).
    lists: &'static [&'static str],
}

/// Every kind of custom field.
pub(crate) const KINDS: &[CustomFieldKind] = &[
    CustomFieldKind {
        fields: "IncidentCustomField",
        values: &["Incident", "IncidentTemplate"],
        lists: &["all-incidents-table"],
    },
    CustomFieldKind {
        fields: "AlertCustomField",
        values: &["Alert"],
        lists: &["all-alerts-table"],
    },
    CustomFieldKind {
        fields: MONITOR_FIELDS,
        values: &["Monitor", "MonitorTemplate"],
        lists: &[
            "all-monitors-table",
            "archived-monitors-table",
            "llm-alerts-monitors-table",
        ],
    },
    CustomFieldKind {
        fields: "ScheduledMaintenanceCustomField",
        values: &["ScheduledMaintenance", "ScheduledMaintenanceTemplate"],
        lists: &["all-scheduled-maintenance-events-table"],
    },
    CustomFieldKind {
        fields: "StatusPageCustomField",
        values: &["StatusPage"],
        lists: &["all-status-pages-table"],
    },
    CustomFieldKind {
        fields: "SecurityCaseCustomField",
        values: &["SecurityCase"],
        lists: &[],
    },
    CustomFieldKind {
        fields: "InventoryItemCustomField",
        values: &["InventoryItem"],
        lists: &["inventory-items-table", "inventory-archived-table"],
    },
    CustomFieldKind {
        fields: "ServiceCustomField",
        values: &["Service"],
        lists: &["service-table"],
    },
    CustomFieldKind {
        fields: "OnCallDutyPolicyCustomField",
        values: &["OnCallDutyPolicy"],
        lists: &["on-call-policies-table"],
    },
    CustomFieldKind {
        fields: "TeamCustomField",
        values: &["Team"],
        lists: &["settings-teams-table"],
    },
    CustomFieldKind {
        fields: "TeamMemberCustomField",
        values: &["ProjectUserProfile"],
        lists: &[],
    },
];

/// An id that a field's row holds.
fn id_in(field: &PgRow, column: &str) -> Option<Uuid> {
    Uuid::parse_str(field.get(column)?.as_str()?).ok()
}

/// The name a field has, if it has one.
fn name_of(field: &PgRow) -> Option<&str> {
    let name = field.get("name").and_then(Value::as_str)?;
    (!name.trim().is_empty()).then_some(name)
}

/// Changes what knows a field of a kind by its name, and what keeps its options, with the field.
#[derive(Debug)]
struct CustomFieldHooks(&'static CustomFieldKind);

#[async_trait]
impl ModelHooks for CustomFieldHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let renames = OptionRenames::read(&update_by.misc_data_props)?;
        if !renames.is_empty() {
            renames.check(ctx, &mut update_by).await?;
        }
        if update_by.data.contains_key("name") {
            update_by.writes.push(Arc::new(rename::Rename(self.0)));
        }
        // After the name, under which the values are by then. Without renames only the fields
        // that copy this one follow its options.
        let is_copied = self.0.fields == MONITOR_FIELDS;
        if !renames.is_empty() || (is_copied && update_by.data.contains_key("dropdownOptions")) {
            update_by.writes.push(Arc::new(FollowOptions {
                kind: self.0,
                renames,
            }));
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers what follows a change of a field, for every kind of custom field.
pub(crate) fn register(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for kind in KINDS {
        registry.register_additional(kind.fields, Arc::new(CustomFieldHooks(kind)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::pg_tables;
    use std::collections::BTreeSet;

    #[test]
    fn every_kind_and_every_table_of_values_is_known() {
        let names = |is_one: fn(&str) -> bool| -> BTreeSet<&str> {
            pg_tables()
                .iter()
                .map(|table| table.table_name)
                .filter(|name| is_one(name))
                .collect()
        };
        assert_eq!(
            KINDS
                .iter()
                .map(|kind| kind.fields)
                .collect::<BTreeSet<_>>(),
            names(|name| name.ends_with("CustomField"))
        );
        assert_eq!(
            KINDS
                .iter()
                .flat_map(|kind| kind.values.iter().copied())
                .collect::<BTreeSet<_>>(),
            names(|name| {
                ou_db_pg::metadata::find_table(name)
                    .is_some_and(|table| table.find_column("customFields").is_some())
            })
        );
    }

    /// The Dashboard's `CustomFieldSavedViews.ts` names the lists of every kind.
    #[test]
    fn the_lists_are_the_dashboards() {
        let source = include_str!(
            "../../../../../packages/Common/Types/CustomField/CustomFieldSavedViews.ts"
        );
        let mut code = String::new();
        for line in source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
        {
            code.extend(line.chars().filter(|c| !c.is_whitespace()));
        }
        let code = code.replace(",]", "]");
        for kind in KINDS {
            let lists = format!("[\"{}\"]", kind.lists.join("\",\"")).replace("[\"\"]", "[]");
            let written = match kind.fields {
                "IncidentCustomField" => {
                    format!("INCIDENT_CUSTOM_FIELD_TABLE_VIEW_IDS:Array<string>={lists}")
                }
                fields => format!("{fields}:{lists}"),
            };
            assert!(code.contains(&written), "{written}");
        }
    }
}
