//! Run Workflow: which workflows a run may start, and the refusals, as
//! Node's `WorkflowRunAsAuthority.assertMayStart` gives them.

use ou_workflow::{WorkflowError, WorkflowRunAs, WorkflowRunAsAuthority};
use std::collections::BTreeSet;

fn role(name: Option<&str>, permissions: &[&str]) -> WorkflowRunAs {
    WorkflowRunAs::CustomRole {
        role_id: "role".to_string(),
        role_name: name.map(str::to_string),
        permissions: permissions
            .iter()
            .map(|p| p.to_string())
            .collect::<BTreeSet<_>>(),
    }
}

/// `None` when the parent may start the child, else the refusal.
fn refusal(caller: &WorkflowRunAs, target: &WorkflowRunAs, name: Option<&str>) -> Option<String> {
    match WorkflowRunAsAuthority::assert_may_start(caller, target, name) {
        Ok(()) => None,
        Err(WorkflowError::BadData(message)) => Some(message),
        Err(other) => Some(format!("not BadData: {other:?}")),
    }
}

#[test]
fn a_raised_child_is_started_only_by_a_parent_holding_its_permissions() {
    let owner = WorkflowRunAs::ProjectOwner;
    let default = WorkflowRunAs::Default;
    let reader = role(Some("Reader"), &["ReadIncident"]);
    let editor = role(Some("Editor"), &["ReadIncident", "EditIncident"]);
    let owner_role = role(Some("Owners"), &["ProjectOwner"]);
    // A member's own permissions are held by every raised parent.
    let member_only = role(
        Some("Member"),
        &["ProjectUser", "CurrentUser", "UnAuthorizedSsoUser"],
    );
    let cases = [
        (&default, &default),
        (&owner, &default),
        (&reader, &default),
        (&owner, &owner),
        (&owner, &editor),
        (&editor, &reader),
        (&reader, &reader),
        (&reader, &member_only),
        (&owner_role, &owner),
        (&owner_role, &editor),
    ];
    let allowed: Vec<Option<String>> = cases
        .iter()
        .map(|(caller, target)| refusal(caller, target, Some("Child")))
        .collect();
    assert_eq!(allowed, vec![None; cases.len()]);

    let refused = [
        (&default, &owner),
        (&default, &reader),
        (&reader, &editor),
        (&reader, &owner),
        (&editor, &owner_role),
    ];
    let messages: Vec<bool> = refused
        .iter()
        .map(|(caller, target)| refusal(caller, target, Some("Child")).is_some())
        .collect();
    assert_eq!(messages, vec![true; refused.len()]);
}

#[test]
fn a_refusal_names_the_child_and_what_it_runs_as() {
    let reader = role(Some("Reader"), &["ReadIncident"]);
    let tail = "which this workflow's own permissions don't include, so this workflow can't start it. Start it from a workflow that runs with the same permissions or more.";
    let messages = [
        refusal(
            &WorkflowRunAs::Default,
            &WorkflowRunAs::ProjectOwner,
            Some("Nightly"),
        ),
        refusal(&reader, &role(Some("Billing"), &["ManageBilling"]), None),
        refusal(&reader, &role(Some(""), &["ManageBilling"]), Some("")),
        refusal(&reader, &role(None, &["ManageBilling"]), Some("Sync")),
    ];
    assert_eq!(
        messages,
        [
            Some(format!("\"Nightly\" runs as Project Owner, {tail}")),
            Some(format!(
                "The workflow this step starts runs as the custom role \"Billing\", {tail}"
            )),
            Some(format!(
                "The workflow this step starts runs as a custom role, {tail}"
            )),
            Some(format!("\"Sync\" runs as a custom role, {tail}")),
        ]
    );
}
