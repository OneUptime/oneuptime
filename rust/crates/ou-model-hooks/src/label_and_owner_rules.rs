//! The hooks every label rule and owner rule inherits (Node's `LabelAndOwnerRuleBaseService`,
//! `Utils/Rules/RuleAction`). A label rule adds the labels it lists, an owner rule the people
//! and teams it lists; an incident, alert or scheduled maintenance rule may also inherit them
//! from what the event touches. A rule that adds nothing matches and does nothing, so a new one
//! is refused - whoever creates it, OneUptime's own writes included - before the records it
//! names are looked up. An update is not held to it: an edit may empty a working rule.
//!
//! The tables are those of Node's `LabelAndOwnerRuleBaseService` subclasses
//! ([`LABEL_AND_OWNER_RULE_TABLES`]; Common's `RustBaseClassTablesGuard` test holds the list to
//! Node's). [`register_label_and_owner_rule_hooks`] puts the base class's hooks under each
//! table's own (`PgHookRegistry::register_base`), so a crate that ports a rule table's hooks
//! registers its own as for any table, and they run after the base class's, as a Node
//! subclass calls `super` first.

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, PgHookRegistry, PgRow,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::Value;
use std::sync::Arc;

/// The tables of Node's `LabelAndOwnerRuleBaseService` subclasses, in order.
pub const LABEL_AND_OWNER_RULE_TABLES: [&str; 71] = [
    "AlertEpisodeLabelRule",
    "AlertEpisodeOwnerRule",
    "AlertLabelRule",
    "AlertOwnerRule",
    "CephClusterLabelRule",
    "CephClusterOwnerRule",
    "CloudResourceLabelRule",
    "CloudResourceOwnerRule",
    "DashboardLabelRule",
    "DashboardOwnerRule",
    "DataAssetLabelRule",
    "DataAssetOwnerRule",
    "DataPipelineOwnerRule",
    "DataStoreLabelRule",
    "DataStoreOwnerRule",
    "DatabaseServerLabelRule",
    "DatabaseServerOwnerRule",
    "DockerHostLabelRule",
    "DockerHostOwnerRule",
    "DockerSwarmClusterLabelRule",
    "DockerSwarmClusterOwnerRule",
    "HostLabelRule",
    "HostOwnerRule",
    "IncidentEpisodeLabelRule",
    "IncidentEpisodeOwnerRule",
    "IncidentLabelRule",
    "IncidentOwnerRule",
    "IncomingCallPolicyLabelRule",
    "IncomingCallPolicyOwnerRule",
    "IoTFleetLabelRule",
    "IoTFleetOwnerRule",
    "KubernetesClusterLabelRule",
    "KubernetesClusterOwnerRule",
    "MessageQueueLabelRule",
    "MessageQueueOwnerRule",
    "MonitorLabelRule",
    "MonitorOwnerRule",
    "NetworkDeviceLabelRule",
    "NetworkDeviceOwnerRule",
    "OnCallDutyPolicyLabelRule",
    "OnCallDutyPolicyOwnerRule",
    "OnCallDutyPolicyScheduleLabelRule",
    "OnCallDutyPolicyScheduleOwnerRule",
    "OpenStackCloudLabelRule",
    "OpenStackCloudOwnerRule",
    "PodmanHostLabelRule",
    "PodmanHostOwnerRule",
    "ProxmoxClusterLabelRule",
    "ProxmoxClusterOwnerRule",
    "RumApplicationLabelRule",
    "RumApplicationOwnerRule",
    "RunbookLabelRule",
    "RunbookOwnerRule",
    "ScheduledMaintenanceLabelRule",
    "ScheduledMaintenanceOwnerRule",
    "ServerlessFunctionLabelRule",
    "ServerlessFunctionOwnerRule",
    "ServiceLabelRule",
    "ServiceLevelObjectiveLabelRule",
    "ServiceLevelObjectiveOwnerRule",
    "ServiceOwnerRule",
    "StatusPageLabelRule",
    "StatusPageOwnerRule",
    "StorageArrayLabelRule",
    "StorageArrayOwnerRule",
    "VMwareVCenterLabelRule",
    "VMwareVCenterOwnerRule",
    "WorkflowLabelRule",
    "WorkflowOwnerRule",
    "XcpNgPoolLabelRule",
    "XcpNgPoolOwnerRule",
];

/// `LABEL_RULE_LIST_COLUMNS`: the list a label rule adds from.
pub const LABEL_RULE_LIST_COLUMNS: [&str; 1] = ["labelsToAdd"];
/// `OWNER_RULE_LIST_COLUMNS`: the lists an owner rule adds from.
pub const OWNER_RULE_LIST_COLUMNS: [&str; 2] = ["ownerUsers", "ownerTeams"];
/// `CREATOR_TEAM_LIST_COLUMNS`: an incident or alert owner rule's Creator's Teams.
pub const CREATOR_TEAM_LIST_COLUMNS: [&str; 1] = ["creatorTeams"];
/// `INHERITED_LABEL_COLUMNS`: an event label rule's Inherit Labels switches.
pub const INHERITED_LABEL_COLUMNS: [&str; 6] = [
    "inheritLabelsFromMonitors",
    "inheritLabelsFromHosts",
    "inheritLabelsFromKubernetesClusters",
    "inheritLabelsFromDockerHosts",
    "inheritLabelsFromPodmanHosts",
    "inheritLabelsFromServices",
];
/// `INHERITED_OWNER_COLUMNS`: an event owner rule's Inherit Owners switches.
pub const INHERITED_OWNER_COLUMNS: [&str; 6] = [
    "inheritOwnersFromMonitors",
    "inheritOwnersFromHosts",
    "inheritOwnersFromKubernetesClusters",
    "inheritOwnersFromDockerHosts",
    "inheritOwnersFromPodmanHosts",
    "inheritOwnersFromServices",
];

/// `LABEL_RULE_ADDS_NOTHING_MESSAGE`.
pub const LABEL_RULE_ADDS_NOTHING_MESSAGE: &str =
    "This label rule adds nothing. Choose at least one label in Labels to Add.";
/// `INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE`.
pub const INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE: &str = "This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch.";
/// `OWNER_RULE_ADDS_NOTHING_MESSAGE`.
pub const OWNER_RULE_ADDS_NOTHING_MESSAGE: &str =
    "This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams.";
/// `INHERITING_OWNER_RULE_ADDS_NOTHING_MESSAGE`.
pub const INHERITING_OWNER_RULE_ADDS_NOTHING_MESSAGE: &str = "This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, or turn on an Inherit Owners switch.";
/// `CREATOR_TEAM_OWNER_RULE_ADDS_NOTHING_MESSAGE`: an incident's or alert's owner rule, which
/// may also add the creator's team.
pub const CREATOR_TEAM_OWNER_RULE_ADDS_NOTHING_MESSAGE: &str = "This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch.";

/// `RuleActionColumns`: what a label or owner rule adds, by column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleAction {
    /// The lists the rule adds from by name.
    pub list_columns: Vec<&'static str>,
    /// The switches that add more when on: an event rule's Inherit switches.
    pub switch_columns: Vec<&'static str>,
}

/// `model.hasColumn(column)`: a column of the table, or one of its lists.
fn has_column(table: &PgTableDescriptor, column: &str) -> bool {
    table.find_column(column).is_some()
        || table
            .relations()
            .iter()
            .any(|relation| relation.property_name == column)
}

/// `columnsOf`: those of `columns` the table has.
fn columns_of(table: &PgTableDescriptor, columns: &[&'static str]) -> Vec<&'static str> {
    columns
        .iter()
        .copied()
        .filter(|column| has_column(table, column))
        .collect()
}

/// `getRuleActionColumns`: what a label or owner rule table adds, by column; `None` for any
/// other table.
pub fn rule_action(table: &PgTableDescriptor) -> Option<RuleAction> {
    let has_every = |columns: &[&str]| columns.iter().all(|column| has_column(table, column));
    let name = table.table_name;
    if name.ends_with("LabelRule") && has_every(&LABEL_RULE_LIST_COLUMNS) {
        return Some(RuleAction {
            list_columns: LABEL_RULE_LIST_COLUMNS.to_vec(),
            switch_columns: columns_of(table, &INHERITED_LABEL_COLUMNS),
        });
    }
    if name.ends_with("OwnerRule") && has_every(&OWNER_RULE_LIST_COLUMNS) {
        let mut list_columns = OWNER_RULE_LIST_COLUMNS.to_vec();
        list_columns.extend(columns_of(table, &CREATOR_TEAM_LIST_COLUMNS));
        return Some(RuleAction {
            list_columns,
            switch_columns: columns_of(table, &INHERITED_OWNER_COLUMNS),
        });
    }
    None
}

/// `isLabelRuleAction`: whether the rule adds labels; otherwise it adds owners.
pub fn is_label_rule_action(action: &RuleAction) -> bool {
    LABEL_RULE_LIST_COLUMNS
        .iter()
        .all(|column| action.list_columns.contains(column))
}

/// `namesSomething`: whether one entry of a list names something - an id as text, an id as the
/// wire writes one, or a record carrying `_id` or `id`.
fn names_something(entry: &Value) -> bool {
    match entry {
        Value::String(text) => !js::trim(text).is_empty(),
        Value::Object(reference) => {
            // An ObjectID keeps its id in `_id`; on the wire it is `{"_type": "ObjectID", ...}`.
            let id = if reference.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                reference.get("value")
            } else {
                let first = reference.get("_id").filter(|id| !js::is_falsy(Some(id)));
                first.or_else(|| reference.get("id"))
            };
            match id {
                None | Some(Value::Null) => false,
                Some(id) => !js::trim(&js::to_string(id)).is_empty(),
            }
        }
        _ => false,
    }
}

/// `doesNewRuleAddSomething`: whether a rule being created adds something - one of its lists
/// names at least one label, person or team, or one of its switches is on (`true` only). A
/// list or switch the create leaves out starts empty, or off.
pub fn does_new_rule_add_something(rule: &PgRow, action: &RuleAction) -> bool {
    let names_anything = action.list_columns.iter().any(|column| {
        rule.get(*column)
            .and_then(Value::as_array)
            .is_some_and(|entries| entries.iter().any(names_something))
    });
    names_anything
        || action
            .switch_columns
            .iter()
            .any(|column| rule.get(*column) == Some(&Value::Bool(true)))
}

/// `getRuleAddsNothingMessage`: the answer to a new rule that adds nothing, in the words of the
/// fields it names.
pub fn rule_adds_nothing_message(action: &RuleAction) -> &'static str {
    let inherits = !action.switch_columns.is_empty();
    if is_label_rule_action(action) {
        return if inherits {
            INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE
        } else {
            LABEL_RULE_ADDS_NOTHING_MESSAGE
        };
    }
    let lists_creator_teams = CREATOR_TEAM_LIST_COLUMNS
        .iter()
        .all(|column| action.list_columns.contains(column));
    if lists_creator_teams {
        CREATOR_TEAM_OWNER_RULE_ADDS_NOTHING_MESSAGE
    } else if inherits {
        INHERITING_OWNER_RULE_ADDS_NOTHING_MESSAGE
    } else {
        OWNER_RULE_ADDS_NOTHING_MESSAGE
    }
}

/// `LabelAndOwnerRuleBaseService.onBeforeCreate`'s own check: a new rule of `table` that adds
/// nothing is refused (400). Any other table passes.
pub fn refuse_rule_that_adds_nothing(
    table: &PgTableDescriptor,
    rule: &PgRow,
) -> Result<(), DbError> {
    match rule_action(table) {
        Some(action) if !does_new_rule_add_something(rule, &action) => Err(DbError::BadData(
            rule_adds_nothing_message(&action).to_string(),
        )),
        _ => Ok(()),
    }
}

/// The hooks of Node's `LabelAndOwnerRuleBaseService`, under a rule table's own.
#[derive(Debug, Default, Clone, Copy)]
pub struct LabelAndOwnerRuleHooks;

#[async_trait]
impl ModelHooks for LabelAndOwnerRuleHooks {
    /// It reads nothing, so it comes first: before the table's own checks and the records the
    /// rule names are looked up.
    async fn check_create_before_references(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        refuse_rule_that_adds_nothing(ctx.table, &create_by.data)
    }
}

/// Puts the base class's hooks under every label and owner rule table's own in `registry`.
pub fn register_label_and_owner_rule_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for table in LABEL_AND_OWNER_RULE_TABLES {
        registry.register_base(table, Arc::new(LabelAndOwnerRuleHooks))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_table;
    use serde_json::json;

    fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
        find_table(name).ok_or(format!("no table {name}"))
    }

    fn rule(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn every_rule_table_is_a_label_or_owner_rule_in_order() -> Result<(), String> {
        let mut sorted = LABEL_AND_OWNER_RULE_TABLES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, LABEL_AND_OWNER_RULE_TABLES.to_vec());
        for name in LABEL_AND_OWNER_RULE_TABLES {
            let action = rule_action(table(name)?).ok_or(name)?;
            assert_eq!(is_label_rule_action(&action), name.ends_with("LabelRule"));
        }
        // Any other table adds nothing to check.
        assert_eq!(rule_action(table("Incident")?), None);
        assert_eq!(rule_action(table("Label")?), None);
        Ok(())
    }

    #[test]
    fn a_rule_adds_what_its_columns_say() -> Result<(), String> {
        let incident_owners = rule_action(table("IncidentOwnerRule")?).ok_or("owner rule")?;
        assert_eq!(
            incident_owners.list_columns,
            vec!["ownerUsers", "ownerTeams", "creatorTeams"]
        );
        assert_eq!(
            incident_owners.switch_columns,
            INHERITED_OWNER_COLUMNS.to_vec()
        );
        let monitor_labels = rule_action(table("MonitorLabelRule")?).ok_or("label rule")?;
        assert_eq!(monitor_labels.list_columns, vec!["labelsToAdd"]);
        assert!(monitor_labels.switch_columns.is_empty());
        for (name, message) in [
            ("MonitorLabelRule", LABEL_RULE_ADDS_NOTHING_MESSAGE),
            ("AlertLabelRule", INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE),
            ("MonitorOwnerRule", OWNER_RULE_ADDS_NOTHING_MESSAGE),
            (
                "ScheduledMaintenanceOwnerRule",
                INHERITING_OWNER_RULE_ADDS_NOTHING_MESSAGE,
            ),
            (
                "AlertOwnerRule",
                CREATOR_TEAM_OWNER_RULE_ADDS_NOTHING_MESSAGE,
            ),
        ] {
            let action = rule_action(table(name)?).ok_or(name)?;
            assert_eq!(rule_adds_nothing_message(&action), message, "{name}");
        }
        Ok(())
    }

    #[test]
    fn an_entry_names_something_as_node_reads_it() {
        for (entry, names) in [
            (json!("44444444-4444-4444-8444-444444444444"), true),
            (json!(" \t"), false),
            (json!({"_id": "a"}), true),
            (json!({"_id": " "}), false),
            (json!({"_id": "", "id": "b"}), true),
            (json!({"_id": 0, "id": 5}), true),
            (json!({"_id": false}), false),
            (json!({"id": null}), false),
            (json!({"_id": {"_type": "ObjectID", "value": "c"}}), true),
            (json!({"_type": "ObjectID", "value": "d"}), true),
            (json!({"_type": "ObjectID", "value": ""}), false),
            (json!({"_type": "ObjectID"}), false),
            (json!({}), false),
            (json!(7), false),
            (json!(null), false),
            (json!(["e"]), false),
        ] {
            assert_eq!(names_something(&entry), names, "{entry}");
        }
    }

    #[test]
    fn a_new_rule_adds_something_by_a_list_entry_or_a_switch_on() -> Result<(), String> {
        let incident_labels = rule_action(table("IncidentLabelRule")?).ok_or("label rule")?;
        for (data, adds) in [
            (json!({}), false),
            (json!({"labelsToAdd": []}), false),
            (json!({"labelsToAdd": [""]}), false),
            (json!({"labelsToAdd": "x"}), false),
            (json!({"labelsToAdd": ["", "x"]}), true),
            (json!({"inheritLabelsFromHosts": false}), false),
            (json!({"inheritLabelsFromHosts": "true"}), false),
            (json!({"inheritLabelsFromHosts": 1}), false),
            (json!({"inheritLabelsFromHosts": true}), true),
            // An owner rule's lists are no label rule's.
            (json!({"ownerUsers": ["x"]}), false),
        ] {
            assert_eq!(
                does_new_rule_add_something(&rule(data.clone()), &incident_labels),
                adds,
                "{data}"
            );
        }
        let refused = refuse_rule_that_adds_nothing(table("IncidentLabelRule")?, &rule(json!({})));
        assert_eq!(
            refused,
            Err(DbError::BadData(
                INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE.to_string()
            ))
        );
        let named = rule(json!({"labelsToAdd": ["x"]}));
        assert_eq!(
            refuse_rule_that_adds_nothing(table("IncidentLabelRule")?, &named),
            Ok(())
        );
        // A table that is no rule is not held to it.
        assert_eq!(
            refuse_rule_that_adds_nothing(table("Incident")?, &rule(json!({}))),
            Ok(())
        );
        Ok(())
    }

    #[test]
    fn label_and_owner_rule_tables_cover_every_label_or_owner_rule_in_schema() {
        let listed: std::collections::BTreeSet<&str> =
            LABEL_AND_OWNER_RULE_TABLES.iter().copied().collect();
        assert_eq!(
            listed.len(),
            LABEL_AND_OWNER_RULE_TABLES.len(),
            "duplicate in LABEL_AND_OWNER_RULE_TABLES"
        );
        let schema_rules: std::collections::BTreeSet<&str> = ou_schema_ir::pg_tables()
            .iter()
            .map(|t| t.table_name)
            .filter(|name| name.ends_with("LabelRule") || name.ends_with("OwnerRule"))
            .collect();
        assert_eq!(
            listed, schema_rules,
            "LABEL_AND_OWNER_RULE_TABLES must cover every *LabelRule and *OwnerRule in schema IR"
        );
    }
}
