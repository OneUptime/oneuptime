//! Which permissions are asked for together.
//!
//! Doing something with a table, a column or a relation takes one permission of a list, and is
//! refused to whoever is blocked from any other of that list. So a block takes a part of every
//! permission that stands in a list with the one it names ([`takes_from`]): somebody who is
//! blocked from Read Incident reads no incident, whether they hold Project Member or Project Admin.

use crate::metadata::OPERATIONAL_RESOURCE_WILDCARDS;
use crate::props::UserPermission;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Permissions of which each lets its holder do one thing.
type Permissions = &'static [&'static str];

/// What one thing takes: a permission of a list, or the wildcard of every operational resource
/// where that counts beside them.
type AccessList = (Permissions, Option<&'static str>);

/// What the server asks by a list of its own, as its roles stand with these permissions in no list
/// of a table. Each stands where it is asked, too: `ou-schema-ir`'s `permission_lists` test names
/// one that is missing here.
const LISTS_OF_THE_SERVER: &[Permissions] = &[
    // To download what a packet capture recorded.
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "DownloadPacketCapture",
        "NetworkAdmin",
    ],
    // To add a notification method for somebody else.
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "ManageProjectUserNotificationMethod",
    ],
    // To choose the payment method a project pays with, and to pay its invoices.
    &[
        "ProjectOwner",
        "ManageProjectBilling",
        "CreateBillingPaymentMethod",
        "EditBillingPaymentMethod",
    ],
    &["ProjectOwner", "ManageProjectBilling", "EditInvoices"],
    RUN_STEPS,
    // To have the next session of a visitor recorded.
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "RumAdmin",
        "TelemetryAdmin",
        "EditRumApplication",
    ],
    // To read what AI coding tools did in the project, and to have it sent somewhere.
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "ProjectMember",
        "CodeAdmin",
        "CodeMember",
        "CodeViewer",
        "ReadCodeRepository",
        "ReadProjectAIAgent",
        "ReadProjectAIAgentTask",
        "ServiceAdmin",
        "ServiceMember",
        "ServiceViewer",
        "ReadAllOperationalResources",
    ],
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "ProjectMember",
        "CodeAdmin",
        "CodeMember",
        "EditCodeRepository",
        "CreateProjectAIAgent",
        "EditProjectAIAgent",
        "CreateAllOperationalResources",
        "EditAllOperationalResources",
    ],
];

/// To complete, skip or cancel the steps of a runbook's run.
const RUN_STEPS: Permissions = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
    "EditRunbookExecution",
];

/// What builds a workflow, changes one, or changes the variables it reads. Held for the whole
/// project, each does so for the workflows that run with the default permissions, which act as
/// Project Admin whatever their author may do. So nobody with a block builds one
/// (`ou_workflow::run_as`).
pub(crate) const BUILDS_WORKFLOWS: Permissions = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "WorkflowAdmin",
    "CreateWorkflow",
    "EditWorkflow",
    "CreateWorkflowVariable",
    "EditWorkflowVariable",
    "DeleteWorkflowVariable",
    "CreateAllOperationalResources",
    "EditAllOperationalResources",
];

/// Where a permission counts, by the numbers of the lists, in order.
#[derive(Debug, Default)]
struct Places {
    /// The lists that name it.
    named: Vec<usize>,
    /// The lists it counts in as their wildcard.
    as_wildcard: Vec<usize>,
}

/// Where every permission counts.
static PLACES: LazyLock<HashMap<&'static str, Places>> = LazyLock::new(|| {
    let mut places: HashMap<&'static str, Places> = HashMap::new();
    for (number, (list, wildcard)) in every_list().into_iter().enumerate() {
        for permission in list {
            places.entry(permission).or_default().named.push(number);
        }
        if let Some(wildcard) = wildcard {
            places.entry(wildcard).or_default().as_wildcard.push(number);
        }
    }
    places
});

/// Every list there is, once.
fn every_list() -> Vec<AccessList> {
    let of_postgres = ou_schema_ir::pg_tables().iter().flat_map(|table| {
        let columns = table.columns().iter().map(|column| {
            [
                column.create_permissions(),
                column.read_permissions(),
                column.update_permissions(),
            ]
        });
        let relations = table.relations().iter().map(|relation| {
            [
                relation.create_permissions(),
                relation.read_permissions(),
                relation.update_permissions(),
            ]
        });
        let own = [
            table.create_permissions(),
            table.read_permissions(),
            table.update_permissions(),
            table.delete_permissions(),
        ];
        lists_of(table.is_operational_resource, own, columns.chain(relations))
    });
    let of_clickhouse = ou_schema_ir::ch_tables().iter().flat_map(|table| {
        let columns = table.columns().iter().map(|column| {
            [
                column.create_permissions(),
                column.read_permissions(),
                column.update_permissions(),
            ]
        });
        let own = [
            table.create_permissions(),
            table.read_permissions(),
            table.update_permissions(),
            table.delete_permissions(),
        ];
        lists_of(table.is_operational_resource, own, columns)
    });
    let of_the_server = LISTS_OF_THE_SERVER.iter().map(|list| (*list, None));
    // The same list is one in memory, whatever asks it.
    let mut seen = HashSet::new();
    of_postgres
        .chain(of_clickhouse)
        .chain(of_the_server)
        .filter(|(list, wildcard)| !list.is_empty() && seen.insert((list.as_ptr(), *wildcard)))
        .collect()
}

/// The lists of a table, and of its columns and relations (`parts`), each in the order of
/// [`OPERATIONAL_RESOURCE_WILDCARDS`]. The table's wildcard counts for a part that lets in
/// everybody the table does.
fn lists_of(
    is_operational_resource: bool,
    own: [Permissions; 4],
    parts: impl Iterator<Item = [Permissions; 3]>,
) -> impl Iterator<Item = AccessList> {
    let wildcards =
        OPERATIONAL_RESOURCE_WILDCARDS.map(|(name, _)| is_operational_resource.then_some(name));
    let of_parts = parts.flat_map(move |part| {
        let with_its_table = part.into_iter().zip(own).zip(wildcards);
        with_its_table.map(|((list, of_table), wildcard)| {
            let counts = !of_table.is_empty() && of_table.iter().all(|name| list.contains(name));
            (list, wildcard.filter(|_| counts))
        })
    });
    own.into_iter().zip(wildcards).chain(of_parts)
}

/// Whether `block`, a row that blocks somebody, takes a part of `permission` from them: something
/// it lets everybody else do, or some of the records it reaches.
pub(crate) fn takes_from(block: &UserPermission, permission: &str) -> bool {
    if block.permission == permission {
        return true;
    }
    let places = |permission: &str| PLACES.get(permission);
    let (Some(blocked), Some(given)) = (places(&block.permission), places(permission)) else {
        return false;
    };
    share_one(&blocked.named, &given.named)
        || share_one(&blocked.named, &given.as_wildcard)
        // A wildcard that is blocked is as if it were not held, which takes nothing from the
        // others. Blocked for some labels, it takes those records away, whatever grants them.
        || (block.has_labels() && share_one(&blocked.as_wildcard, &given.named))
}

/// Whether two ordered lists of numbers have one in common.
fn share_one(one: &[usize], other: &[usize]) -> bool {
    let (shorter, longer) = if one.len() < other.len() {
        (one, other)
    } else {
        (other, one)
    };
    shorter
        .iter()
        .any(|number| longer.binary_search(number).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grant_ceiling::is_assignable_to_tenant;

    const LABEL: &str = "c1000000-0000-4000-8000-000000000001";

    #[test]
    fn a_block_takes_from_the_permissions_that_are_asked_together_with_it() {
        for (blocked, labels, permission, takes) in [
            ("ReadProjectIncident", None, "ProjectMember", true),
            ("ReadProjectIncident", None, "ProjectOwner", true),
            ("ReadProjectIncident", None, "MonitorViewer", false),
            ("IncidentViewer", None, "ReadProjectIncident", true),
            ("DeleteProject", None, "ProjectMember", false),
            ("ReadProjectIncident", Some(LABEL), "ProjectMember", true),
            // Every incident is read with the wildcard, too. Blocked from it, somebody reads those
            // that another permission lets them; for a label, none that carries it.
            (
                "ReadProjectIncident",
                None,
                "ReadAllOperationalResources",
                true,
            ),
            (
                "ReadAllOperationalResources",
                None,
                "ReadProjectIncident",
                false,
            ),
            (
                "ReadAllOperationalResources",
                Some(LABEL),
                "ReadProjectIncident",
                true,
            ),
            (
                "ReadAllOperationalResources",
                Some(LABEL),
                "ReadProjectTeam",
                false,
            ),
            // What the server asks by a list of its own: to complete a step of a runbook, to have
            // a session recorded, to read and to send on what AI coding tools did.
            ("EditRunbookExecution", None, "ProjectMember", true),
            ("EditRunbookExecution", None, "RunbookMember", true),
            ("CreateRunbookExecution", None, "EditRunbookExecution", true),
            ("EditRunbookExecution", None, "RunbookViewer", false),
            ("EditRumApplication", None, "TelemetryAdmin", true),
            ("ReadProjectAIAgentTask", None, "ServiceViewer", true),
            ("EditProjectAIAgent", None, "CodeMember", true),
            // What no table asks.
            ("DownloadPacketCapture", None, "NetworkAdmin", true),
            ("EditInvoices", None, "ManageProjectBilling", true),
            ("AuthorizeMcpClient", None, "ProjectOwner", false),
            ("AuthorizeMcpClient", None, "AuthorizeMcpClient", true),
            ("NoSuchPermission", None, "ProjectOwner", false),
        ] {
            let block = UserPermission::block(blocked).with_labels(labels);
            assert_eq!(
                takes_from(&block, permission),
                takes,
                "{blocked} for {labels:?}, {permission}"
            );
        }
    }

    /// A permission that stood in no list would be taken a part of by no block, and take none.
    #[test]
    fn every_permission_that_can_be_given_is_asked_somewhere() {
        let unasked: Vec<&str> = ou_schema_ir::permission_titles()
            .iter()
            .map(|(permission, _)| *permission)
            .filter(|permission| is_assignable_to_tenant(permission))
            .filter(|permission| !PLACES.contains_key(permission))
            .collect();
        // Anybody in a project may connect an AI coding tool, but whom a block on this one keeps
        // from it.
        assert_eq!(unasked, ["AuthorizeMcpClient"]);
    }
}
