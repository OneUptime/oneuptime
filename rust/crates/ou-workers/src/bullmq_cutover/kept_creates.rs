//! What the follow-up job of a Node.js release keeps of its record's create, in the terms of this
//! server's creates.

use ou_db_pg::hooks::CreateBy;
use ou_db_pg::{InteractionProps, PgRow};
use serde_json::{json, Value};

/// The create of a record that `creator` made, as its row says, with what the job's `context`
/// keeps of it, and what the first hook of an incident or an episode hands on to the later ones.
pub(crate) fn create_kept_by_node(context: &Value, creator: InteractionProps) -> (CreateBy, Value) {
    let is_there = |name: &str| context.get(name).is_some_and(|value| !value.is_null());
    // What only a create of OneUptime's own carries.
    let is_root = context["isCreatedAsRoot"] == json!(true)
        || context["notifyOwners"] == json!(true)
        || is_there("monitorCreateAdditions")
        || is_there("groupingRuleAdditions");
    let props = if is_root {
        InteractionProps {
            user_id: creator.user_id,
            ..InteractionProps::root()
        }
    } else {
        creator
    };
    let mut create_by = CreateBy::new(PgRow::new(), props);
    for (kept_as, name) in [
        ("ownerUserIds", "ownerUsers"),
        ("ownerTeamIds", "ownerTeams"),
        ("notifyOwners", "notifyOwners"),
        ("monitorCreateAdditions", "monitorCreateAdditions"),
        ("groupingRuleAdditions", "groupingRuleAdditions"),
    ] {
        if is_there(kept_as) {
            create_by
                .misc_data_props
                .insert(name.to_string(), context[kept_as].clone());
        }
    }
    let handed_on = if is_there("declaredFromAlertIds") {
        json!({
            "alertIdsToLink": context["declaredFromAlertIds"],
            "acknowledgedAlertStateId": null,
            "alertIdsToAcknowledge": [],
            "carryOverAlertOwners": context["carriesOverAlertOwners"] == json!(true),
            "declaredByRuleName": null,
        })
    } else if is_there("memberIds") {
        json!({ "memberIds": context["memberIds"] })
    } else {
        Value::Null
    };
    (create_by, handed_on)
}
