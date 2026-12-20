//! Multi-tenant RBAC, column ACLs, label & owned record scoping, per-record column
//! withholding, billing/edition gates, and sort/query/create/update permission checks.

use crate::kept_columns;
use crate::labelled_references::{labelled_references, LabelJoin, LabelledReference};
use crate::metadata::{
    current_user_column, find_column, find_link_table_relation, find_relation, find_table,
    is_excluded_for_read, is_owner_only_column, is_parent_read_optional, is_replaced_on_create,
    is_retired_column, is_server_owned_on_create, is_server_owned_on_update, join_table_columns,
    operational_wildcard_for, parent_access_rule, parent_list_rule, target_table_of,
    BillingPlanGateRegistry, OwnerTableEntry, OwnerTableRegistry, ParentAccessRule, ParentListRule,
};
use crate::owned_scope::{has_owners, narrows_records, owned_records_condition, owned_through};
use crate::props::{
    DatabaseRequestType, DbError, InteractionProps, PlanType, UserPermission,
    UserTenantAccessPermission, UserType,
};
use crate::query::{
    extract_uuid, sanitize_retired_query, validate_uuid, ScopePredicate, ScopedQueryBranch,
};
use crate::related_columns::{
    check_owner_only_columns, check_select_depth, is_held_to_its_own_read,
    is_read_by_every_reader_of_relation, related_reach,
};
use crate::table_permission::{
    block_refusal_clause, column_query_refusal, column_select_refusal, column_sort_refusal,
    column_write_refusal, deep_relation_sort_outside_reach_refusal,
    missing_table_permission_refusal, relation_query_refusal, relation_select_refusal,
    relation_sort_refusal,
};
use ou_schema_ir::{
    permission_display_title, permission_title, PgColumnDescriptor, PgRelationDescriptor,
    PgTableDescriptor,
};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Minimum SCIM bearer token length permitted during tighten-only rotation without Enterprise license.
pub const MIN_ROTATED_SCIM_BEARER_TOKEN_LENGTH: usize = 32;

/// Why a row somebody adds for themselves is refused in a project they are not a member of
/// (`CreatePermission.NOT_A_PROJECT_MEMBER_MESSAGE`): the words for a project the caller may
/// not open, whether it exists or not.
pub const NOT_A_PROJECT_MEMBER_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// Why such a create whose request names no project is refused
/// (`CreatePermission.PROJECT_REQUIRED_MESSAGE`).
pub const PROJECT_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// Permissions every caller of a project holds without being given them (Node's
/// `AUTO_GRANTED_TENANT_PERMISSIONS`): holding one says nothing about a role.
const AUTO_GRANTED_TENANT_PERMISSIONS: &[&str] = &[
    "CurrentUser",
    "Public",
    "UnAuthorizedSsoUser",
    "ProjectApiKey",
];

/// Columns whose read list mirrors the table's read list with `UnAuthorizedSsoUser` mapped to
/// `ProjectApiKey` (`TIMESTAMP_ACCESS_CONTROL_COLUMNS` in `DatabaseBaseModel`).
const TIMESTAMP_ACCESS_CONTROL_COLUMNS: &[&str] = &["createdAt", "deletedAt", "updatedAt"];

/// Base-model columns recording who created or last modified a record (`RECORD_ACTOR_COLUMNS` in
/// `packages/Common/Types/Database/RecordActor.ts`).
const RECORD_ACTOR_COLUMNS: &[&str] = &[
    "createdByActorType",
    "createdByActorId",
    "lastModifiedAt",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
];

/// Relation property in `RECORD_ACTOR_COLUMNS` (`LAST_MODIFIED_BY_USER_COLUMN`).
const LAST_MODIFIED_BY_USER_RELATION: &str = "lastModifiedByUser";

/// Columns merged with the concrete model's table ACL by `OnCallRuleBaseModel`.
const ON_CALL_RULE_COLUMNS: &[&str] = &[
    "whenToPage",
    "workingHours",
    "workingHoursTimezone",
    "workingHoursHolidayCalendarId",
    "aiHoldTimeInMinutes",
    "pageAs",
];

/// Relation merged with the concrete model's table ACL by `OnCallRuleBaseModel`.
const ON_CALL_RULE_RELATION: &str = "workingHoursHolidayCalendar";

/// `DatabaseBaseModel`'s `timestampReadPermissions`: replaces `UnAuthorizedSsoUser` with
/// `ProjectApiKey`, deduplicating while preserving declared order.
fn timestamp_read_permissions(table_read: &[&'static str]) -> Vec<&'static str> {
    if !table_read.contains(&"UnAuthorizedSsoUser") {
        return table_read.to_vec();
    }
    let mut out: Vec<&'static str> = Vec::with_capacity(table_read.len());
    for &perm in table_read {
        let mapped = if perm == "UnAuthorizedSsoUser" {
            "ProjectApiKey"
        } else {
            perm
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

/// `DatabaseBaseModel`'s `getRecordActorReaders`: whoever may read `createdByUserId` (when
/// declared on the model), otherwise the table's readers, never `Public`.
fn record_actor_readers(table: &PgTableDescriptor) -> Vec<&'static str> {
    let source = find_column(table, "createdByUserId")
        .and_then(PgColumnDescriptor::declared_read_permissions)
        .unwrap_or_else(|| table.read_permissions());
    source
        .iter()
        .copied()
        .filter(|&perm| perm != "Public")
        .collect()
}

/// Whether `table` is a `RuleBaseModel` subclass (declares both `criteria` and `emptiedLimits`).
fn is_rule_base_model(table: &PgTableDescriptor) -> bool {
    find_column(table, "criteria").is_some() && find_column(table, "emptiedLimits").is_some()
}

/// Whether `table` is an `OnCallRuleBaseModel` subclass (declares every working-hours column).
fn is_on_call_rule_base_model(table: &PgTableDescriptor) -> bool {
    ON_CALL_RULE_COLUMNS
        .iter()
        .all(|col| find_column(table, col).is_some())
}

/// Effective CRUD permission list for a column, matching Node's `DatabaseBaseModel`,
/// `RuleBaseModel`, and `OnCallRuleBaseModel` merged column access control (#13919).
pub fn effective_column_permissions(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
    op: DatabaseRequestType,
) -> Vec<&'static str> {
    if op == DatabaseRequestType::Delete {
        return Vec::new();
    }
    match col.name {
        "_id" => RbacEngine::table_permissions(table, op).to_vec(),
        name if TIMESTAMP_ACCESS_CONTROL_COLUMNS.contains(&name) => match op {
            DatabaseRequestType::Read => timestamp_read_permissions(table.read_permissions()),
            _ => RbacEngine::table_permissions(table, op).to_vec(),
        },
        "version" => match op {
            DatabaseRequestType::Read => timestamp_read_permissions(table.read_permissions()),
            _ => Vec::new(),
        },
        name if RECORD_ACTOR_COLUMNS.contains(&name) => match op {
            DatabaseRequestType::Read => record_actor_readers(table),
            _ => Vec::new(),
        },
        "criteria" if !col.has_declared_access_control() && is_rule_base_model(table) => {
            RbacEngine::table_permissions(table, op).to_vec()
        }
        "emptiedLimits" if !col.has_declared_access_control() && is_rule_base_model(table) => {
            match op {
                DatabaseRequestType::Read => table.read_permissions().to_vec(),
                _ => Vec::new(),
            }
        }
        name if !col.has_declared_access_control()
            && ON_CALL_RULE_COLUMNS.contains(&name)
            && is_on_call_rule_base_model(table) =>
        {
            RbacEngine::table_permissions(table, op).to_vec()
        }
        _ => match op {
            DatabaseRequestType::Create => col.create_permissions().to_vec(),
            DatabaseRequestType::Read => col.read_permissions().to_vec(),
            DatabaseRequestType::Update => col.update_permissions().to_vec(),
            DatabaseRequestType::Delete => Vec::new(),
        },
    }
}

/// Effective CRUD permission list for a relation property, matching Node's merged
/// `getColumnAccessControlForAllColumns` (#13918, #13919).
pub fn effective_relation_permissions(
    table: &PgTableDescriptor,
    rel: &PgRelationDescriptor,
    op: DatabaseRequestType,
) -> Vec<&'static str> {
    if op == DatabaseRequestType::Delete {
        return Vec::new();
    }
    if rel.property_name == LAST_MODIFIED_BY_USER_RELATION {
        return match op {
            DatabaseRequestType::Read => record_actor_readers(table),
            _ => Vec::new(),
        };
    }
    if rel.property_name == ON_CALL_RULE_RELATION
        && !rel.has_declared_access_control()
        && is_on_call_rule_base_model(table)
    {
        return RbacEngine::table_permissions(table, op).to_vec();
    }
    match op {
        DatabaseRequestType::Create => rel.create_permissions().to_vec(),
        DatabaseRequestType::Read => rel.read_permissions().to_vec(),
        DatabaseRequestType::Update => rel.update_permissions().to_vec(),
        DatabaseRequestType::Delete => Vec::new(),
    }
}

/// Node's `HeldPermissionsUtil.getColumnWildcard`: an operational resource column accepts its
/// table's `*AllOperationalResources` wildcard only when the column lets in every permission its
/// table accepts for `op`.
pub(crate) fn column_wildcard_for(
    table: &PgTableDescriptor,
    op: DatabaseRequestType,
    col_perms: &[&str],
) -> Option<&'static str> {
    let table_perms = RbacEngine::table_permissions(table, op);
    if table_perms.is_empty() {
        return None;
    }
    let covers_table = table_perms.iter().all(|perm| col_perms.contains(perm));
    if !covers_table {
        return None;
    }
    operational_wildcard_for(table, op)
}

/// Node's `ColumnPermissions.getExcludedColumnNamesForRead`: while a session awaits its project's
/// SSO sign-in, only `_id` is skipped so `createdAt`/`updatedAt`/`deletedAt`/`version` stay checked.
pub(crate) fn is_excluded_for_read_with_props(col_name: &str, props: &InteractionProps) -> bool {
    let sso_awaited = props
        .normalized_tenant_id()
        .as_deref()
        .and_then(|tid| props.tenant_access(tid))
        .is_some_and(|access| access.is_sso_sign_in_awaited);
    if sso_awaited {
        col_name == "_id"
    } else {
        is_excluded_for_read(col_name)
    }
}

/// Formats Node's `TablePermission.checkTableLevelBlockPermissions` refusal for the first matching
/// table-wide block row in `held` (preferring row order in `held.rows`, then `accepted` order).
fn find_table_block_refusal(
    held: &HeldPermissions,
    accepted: &[&str],
    op: DatabaseRequestType,
    singular_name: &str,
) -> Option<String> {
    if let Some(row) = held.rows.iter().find(|row| {
        row.is_block_row() && !row.has_labels() && accepted.contains(&row.permission.as_str())
    }) {
        let title = permission_display_title(&row.permission);
        let teams: Vec<&str> = row.team_name.as_deref().into_iter().collect();
        return Some(format!(
            "You are not authorized to {} {} because {}.",
            op.verb(),
            singular_name,
            block_refusal_clause(title, &teams)
        ));
    }
    let (blocked_perm, teams) = held.find_table_wide_block(accepted)?;
    let title = permission_display_title(&blocked_perm);
    let team_refs: Vec<&str> = teams.iter().map(String::as_str).collect();
    Some(format!(
        "You are not authorized to {} {} because {}.",
        op.verb(),
        singular_name,
        block_refusal_clause(title, &team_refs)
    ))
}

/// `table`'s own labels: their join table, and its columns naming the record and the label.
/// `None` for a model that carries no labels.
pub(crate) fn label_join_of(table: &PgTableDescriptor) -> Option<(String, String, String)> {
    let rel = table
        .access_control_column
        .and_then(|col| find_relation(table, col))?;
    let join_table = rel.join_table?;
    let (source_fk, target_fk) = join_table_columns(table, rel);
    Some((join_table.to_string(), source_fk, target_fk))
}

/// The list of labelled parents `table`'s rows are read through (an announcement's status pages),
/// and where the parents hold their labels.
fn labelled_parent_list(table: &PgTableDescriptor) -> Option<(ParentListRule, LabelJoin)> {
    let list = parent_list_rule(table)?;
    let labels = LabelJoin::of(find_table(&list.parent_table)?)?;
    Some((list, labels))
}

/// The records `kind` holds the labels of that carry one of `label_ids`.
fn carrying(kind: LabelJoin, label_ids: &[Uuid]) -> ScopePredicate {
    ScopePredicate::HasAnyLabel {
        join_table: kind.join_table,
        source_fk: kind.source_fk,
        target_fk: kind.target_fk,
        label_ids: label_ids.to_vec(),
    }
}

/// Node's `ReadPermission.addParentLabelBlockToQuery`: what a block with labels leaves of a model
/// without labels of its own - the rows that belong to, or name, no record carrying one of
/// `label_ids`. The parents of a list it is read through (an announcement's status pages) carry
/// none of them; and each labelled record a row names by key (its parent among them, and the
/// resource whose telemetry it is) carries none, a row naming none there staying.
fn blocked_labels_condition_for_unlabelled(
    table: &PgTableDescriptor,
    label_ids: &[Uuid],
) -> Vec<ScopePredicate> {
    let on_no_parent = labelled_parent_list(table)
        .map(|(list, labels)| label_condition(&list, vec![carrying(labels, label_ids)], false));
    let naming_none =
        references_of(table)
            .into_iter()
            .map(|reference| ScopePredicate::KeyLinkedToNoLabel {
                column: reference.column.to_string(),
                kinds: reference.kinds,
                label_ids: label_ids.to_vec(),
            });
    on_no_parent.into_iter().chain(naming_none).collect()
}

/// The labelled records a row of `table` names ([`labelled_references`]), the key of a model read
/// as the telemetry it came from weighed by every kind of resource that sends telemetry
/// ([`telemetry_resource_kinds`]).
fn references_of(table: &PgTableDescriptor) -> Vec<LabelledReference> {
    let mut references = labelled_references(table).to_vec();
    let Some((key, resources)) = telemetry_resource_kinds(table) else {
        return references;
    };
    match references
        .iter_mut()
        .find(|reference| reference.column == key)
    {
        Some(reference) => {
            for (table, kind) in resources {
                if !reference.kinds.contains(&kind) {
                    reference.kinds.push(kind);
                    reference.tables.push(table);
                }
            }
        }
        None => references.push(LabelledReference {
            column: key,
            tables: resources.iter().map(|(table, _)| *table).collect(),
            kinds: resources.into_iter().map(|(_, labels)| labels).collect(),
            of_any_kind: false,
        }),
    }
    references
}

/// The key of a model read as the telemetry it came from (an exception group) that names the
/// resource that sent it, and each kind of resource that sends telemetry, with where the kind's
/// labels are. Each operation on such a model keeps to the resources the caller's grants and
/// blocks for it reach, as every read of the telemetry itself does (Node's
/// `TelemetryExceptionService.addExceptionScope`). `None` for every other model.
fn telemetry_resource_kinds(
    table: &PgTableDescriptor,
) -> Option<(&'static str, Vec<(&'static str, LabelJoin)>)> {
    let model = owned_through(table.table_name).filter(|model| model.includes_project_scope)?;
    let kinds = OwnerTableRegistry::ALL
        .iter()
        .filter(|kind| kind.can_own_telemetry)
        .filter_map(|kind| {
            Some((
                kind.table_name,
                LabelJoin::of(find_table(kind.table_name)?)?,
            ))
        })
        .collect();
    Some((model.key, kinds))
}

/// What a caller whose grants on the metric catalogue reach some resources alone - by their labels,
/// or by who owns them - reaches of it (Node's `MetricTypeService.addCatalogueScope`). A metric
/// type names the services that report it, and no other resource that does: so whoever reaches a
/// resource of any other kind reaches every metric type, since that resource may report any of
/// them, and whoever reaches services alone reaches what one of them reports, and what no service
/// does. `None` for every other model, for a grant over the project, and without a project.
fn metric_catalogue_scope(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
    held: &HeldPermissions,
) -> Option<ScopePredicate> {
    let services = find_relation(table, "services").filter(|_| table.table_name == "MetricType")?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())?;
    let accepted = RbacEngine::table_permissions(table, op);
    let grants = held.matching_allow_rows(accepted, None);
    if grants.is_empty() || grants.iter().any(|row| row.is_project_wide()) {
        return None;
    }
    let ids = |texts: &mut dyn Iterator<Item = &String>| -> Vec<Uuid> {
        texts
            .filter_map(|text| Uuid::parse_str(text.trim()).ok())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let label_ids = ids(&mut grants
        .iter()
        .filter(|row| row.is_limited_to_labels())
        .flat_map(|row| &row.label_ids));
    let owned: Vec<_> = grants.iter().filter(|row| row.is_owned_scoped()).collect();
    let team_ids = ids(&mut owned.iter().filter_map(|row| row.team_id.as_ref()));
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let blocked_ids = held.matching_labelled_block_ids(accepted, None);

    // The resources of a kind the grants reach, less those a block with labels takes away.
    let reached = |kind: &OwnerTableEntry| -> Option<Vec<ScopePredicate>> {
        let (join_table, source_fk, target_fk) = label_join_of(find_table(kind.table_name)?)?;
        let mut by = vec![ScopePredicate::HasAnyLabel {
            join_table: join_table.clone(),
            source_fk: source_fk.clone(),
            target_fk: target_fk.clone(),
            label_ids: label_ids.clone(),
        }];
        if !owned.is_empty() {
            by.push(ScopePredicate::OwnedByGrant {
                owner_user_table: kind.owner_user_table.to_string(),
                owner_team_table: kind.owner_team_table.to_string(),
                fk_column: kind.fk_column.to_string(),
                user_id,
                grant_team_ids: team_ids.clone(),
            });
        }
        let mut reached = vec![ScopePredicate::Or(by)];
        if !blocked_ids.is_empty() {
            reached.push(ScopePredicate::NotHasAnyLabel {
                join_table,
                source_fk,
                target_fk,
                label_ids: blocked_ids.clone(),
            });
        }
        Some(reached)
    };

    let join_table = services.join_table?.to_string();
    let (source_fk, service_fk) = join_table_columns(table, services);
    let mut reaches = vec![ScopePredicate::LinkedToNothing {
        join_table: join_table.clone(),
        source_fk: source_fk.clone(),
    }];
    for kind in OwnerTableRegistry::ALL
        .iter()
        .filter(|kind| kind.can_own_telemetry)
    {
        let Some(predicates) = reached(kind) else {
            continue;
        };
        reaches.push(match kind.table_name == services.target_table {
            true => ScopePredicate::ParentListReadable {
                join_table: join_table.clone(),
                child_fk: source_fk.clone(),
                parent_fk: service_fk.clone(),
                parent_table: kind.table_name.to_string(),
                parent_predicates: predicates,
                on_one: true,
                is_live: true,
            },
            false => ScopePredicate::ProjectHasRecord {
                table: kind.table_name.to_string(),
                project_id,
                predicates,
            },
        });
    }
    Some(ScopePredicate::Or(reaches))
}

/// Node's `ReadPermission.getGrantedLabelsCondition`: what a grant limited to `label_ids` reaches
/// of a model without labels of its own - the rows that name no labelled record at all, and those
/// of which one record they belong to or name carries one of the labels, whichever it is. The
/// telemetry of a resource (an exception group) is reached through the resource that sent it
/// alone (Node's `TelemetryExceptionService.addExceptionScope`).
///
/// `None` for a model whose rows name no labelled record (`IncidentState`, `IncidentSeverity`,
/// `AlertState`, `AlertSeverity`, `MonitorStatus`, the note templates): they are about none of
/// them, and the grant reaches every one (#14487).
fn granted_labels_condition_for_unlabelled(
    table: &PgTableDescriptor,
    label_ids: &[Uuid],
) -> Option<ScopePredicate> {
    if let Some((key, resources)) = telemetry_resource_kinds(table) {
        let branches = resources
            .into_iter()
            .map(|(parent_table, labels)| ScopePredicate::ParentReadable {
                child_fk_column: key.to_string(),
                parent_table: parent_table.to_string(),
                parent_predicates: vec![carrying(labels, label_ids)],
            })
            .collect();
        return Some(ScopePredicate::Or(branches));
    }
    let references = labelled_references(table);
    let list = labelled_parent_list(table);
    if references.is_empty() && list.is_none() {
        return None;
    }
    let keys = references
        .iter()
        .map(|reference| reference.column.to_string())
        .collect();
    let names_no_record = ScopePredicate::AllColumnsNull(keys);
    let mut branches = Vec::with_capacity(references.len() + 2);
    match list {
        Some((list, labels)) => {
            let on_no_parent = label_condition(&list, Vec::new(), false);
            branches.push(ScopePredicate::And(vec![names_no_record, on_no_parent]));
            let one_carries = vec![carrying(labels, label_ids)];
            branches.push(label_condition(&list, one_carries, true));
        }
        None => branches.push(names_no_record),
    }
    for reference in references {
        branches.push(ScopePredicate::KeyLinkedToAnyLabel {
            column: reference.column.to_string(),
            kinds: reference.kinds.clone(),
            label_ids: label_ids.to_vec(),
        });
    }
    Some(ScopePredicate::Or(branches))
}

/// What `parent_predicates` - of the record `rule` names - leave of `table`'s rows: those whose
/// parent meets them. A grant limited to labels or to owned records reaches some of the parents,
/// so a row that names none is left out; blocks with labels alone take away only the parents
/// carrying them, so it stays (Node's `ReadPermission.getParentBlockedLabelsCondition`).
fn parent_condition(
    table: &PgTableDescriptor,
    rule: &ParentAccessRule,
    parent_predicates: Vec<ScopePredicate>,
) -> Option<ScopePredicate> {
    if parent_predicates.is_empty() {
        return None;
    }
    let key = &rule.parent_fk_column;
    let may_name_none = find_column(table, key).is_some_and(|column| column.nullable);
    let are_blocks = parent_predicates.iter().all(is_labelled_block);
    let on_parent = ScopePredicate::ParentReadable {
        child_fk_column: key.clone(),
        parent_table: rule.parent_table.clone(),
        parent_predicates,
    };
    if may_name_none && are_blocks {
        let naming_none = ScopePredicate::AllColumnsNull(vec![key.clone()]);
        return Some(ScopePredicate::Or(vec![naming_none, on_parent]));
    }
    Some(on_parent)
}

/// Whether `predicate` is what a block with labels leaves in (`blocked_label_predicates`).
fn is_labelled_block(predicate: &ScopePredicate) -> bool {
    matches!(
        predicate,
        ScopePredicate::NotHasAnyLabel { .. }
            | ScopePredicate::KeyLinkedToNoLabel { .. }
            | ScopePredicate::ParentListReadable { on_one: false, .. }
    )
}

/// What `parent_predicates` - of the parents `list` names - leave of the rows: those on none of the
/// parents carrying a label a block takes away, and those on one parent that meets the rest.
pub(crate) fn list_conditions(
    list: &ParentListRule,
    parent_predicates: Vec<ScopePredicate>,
) -> Vec<ScopePredicate> {
    let mut conditions = Vec::new();
    let mut reached = Vec::new();
    for pred in parent_predicates {
        match pred {
            ScopePredicate::NotHasAnyLabel {
                join_table,
                source_fk,
                target_fk,
                label_ids,
            } => {
                let carrying = ScopePredicate::HasAnyLabel {
                    join_table,
                    source_fk,
                    target_fk,
                    label_ids,
                };
                conditions.push(label_condition(list, vec![carrying], false));
            }
            other => reached.push(other),
        }
    }
    if !reached.is_empty() {
        conditions.push(list_condition(list, reached, (true, true)));
    }
    conditions
}

/// The rows on one of the parents `list` names that meets `parent_predicates` - or, unless
/// `on_one`, on none that does - as the label rule weighs them: by every parent listed, a deleted
/// one among them.
fn label_condition(
    list: &ParentListRule,
    parent_predicates: Vec<ScopePredicate>,
    on_one: bool,
) -> ScopePredicate {
    list_condition(list, parent_predicates, (on_one, false))
}

/// The rows on one of the parents `list` names that meets `parent_predicates` - or, unless
/// `on_one`, on none that does - a deleted parent counting as none when `is_live`.
fn list_condition(
    list: &ParentListRule,
    parent_predicates: Vec<ScopePredicate>,
    (on_one, is_live): (bool, bool),
) -> ScopePredicate {
    ScopePredicate::ParentListReadable {
        join_table: list.join_table.clone(),
        child_fk: list.child_fk.clone(),
        parent_fk: list.parent_fk.clone(),
        parent_table: list.parent_table.clone(),
        parent_predicates,
        on_one,
        is_live,
    }
}

/// The teams a block comes from, said after "is blocked": `" by team Ops, Sec"`, or nothing
/// when no team is named.
fn team_clause(teams: &[String]) -> String {
    if teams.is_empty() {
        String::new()
    } else {
        format!(" by team {}", teams.join(", "))
    }
}

/// Summary of a caller's effective allow/block permissions in one project (parity with `HeldPermissions.ts`).
#[derive(Debug, Clone, Default)]
pub struct HeldPermissions {
    /// Every permission granted by at least one allow row (or global permission).
    pub allowed: HashSet<String>,
    /// Allow permissions reaching the entire project (not limited to labels or Owned scope).
    pub allowed_project_wide: HashSet<String>,
    /// Permissions blocked table-wide (block row with no labels).
    pub blocked: HashSet<String>,
    /// Permissions blocked only on specific labels.
    pub blocked_for_some_labels: HashSet<String>,
    /// Team names responsible for each table-wide block (for explicit refusal messages).
    pub blocked_team_names: HashMap<String, Vec<String>>,
    /// Raw tenant permission rows.
    pub rows: Vec<UserPermission>,
}

impl HeldPermissions {
    /// Builds `HeldPermissions` from tenant rows and optional global permissions.
    pub fn from_rows(rows: &[UserPermission], global_permissions: &[String]) -> Self {
        let mut held = Self {
            rows: rows.to_vec(),
            ..Self::default()
        };

        for gp in global_permissions {
            held.allowed.insert(gp.clone());
            held.allowed_project_wide.insert(gp.clone());
        }

        for row in rows {
            if row.permission.is_empty() {
                continue;
            }
            if row.is_block_row() {
                if row.has_labels() {
                    held.blocked_for_some_labels.insert(row.permission.clone());
                } else {
                    held.blocked.insert(row.permission.clone());
                    if let Some(team_name) = row
                        .team_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let entry = held
                            .blocked_team_names
                            .entry(row.permission.clone())
                            .or_default();
                        if !entry.iter().any(|existing| existing == team_name) {
                            entry.push(team_name.to_string());
                        }
                    }
                }
                continue;
            }
            held.allowed.insert(row.permission.clone());
            if row.is_project_wide() {
                held.allowed_project_wide.insert(row.permission.clone());
            }
        }

        held
    }

    /// Returns `(blocked_permission, team_names)` if any permission in `accepted` is blocked table-wide.
    pub fn find_table_wide_block(&self, accepted: &[&str]) -> Option<(String, Vec<String>)> {
        for &perm in accepted {
            if self.blocked.contains(perm) {
                let teams = self
                    .blocked_team_names
                    .get(perm)
                    .cloned()
                    .unwrap_or_default();
                return Some((perm.to_string(), teams));
            }
        }
        None
    }

    /// Returns `true` if caller holds an unblocked allow for any permission in `accepted`
    /// (or the operational wildcard if non-empty and unblocked).
    pub fn is_granted_any(&self, accepted: &[&str], wildcard: Option<&str>) -> bool {
        if accepted.is_empty() {
            return false;
        }
        if accepted.iter().any(|&p| self.allowed.contains(p)) {
            return true;
        }
        if let Some(wc) = wildcard {
            return self.allowed.contains(wc) && !self.blocked.contains(wc);
        }
        false
    }

    /// Collects all allow rows matching `accepted` or an unblocked `wildcard`.
    pub fn matching_allow_rows<'a>(
        &'a self,
        accepted: &[&str],
        wildcard: Option<&str>,
    ) -> Vec<&'a UserPermission> {
        let wc_usable = wildcard.filter(|wc| !self.blocked.contains(*wc));
        self.rows
            .iter()
            .filter(|r| {
                r.is_allow_row()
                    && (accepted.contains(&r.permission.as_str())
                        || wc_usable.is_some_and(|wc| r.permission == wc))
            })
            .collect()
    }

    /// Collects all labelled block rows matching `accepted` (or `wildcard`).
    pub fn matching_labelled_block_ids(
        &self,
        accepted: &[&str],
        wildcard: Option<&str>,
    ) -> Vec<Uuid> {
        let mut seen = BTreeSet::new();
        for row in &self.rows {
            if !row.is_block_row() || !row.has_labels() {
                continue;
            }
            let matches = accepted.contains(&row.permission.as_str())
                || wildcard.is_some_and(|wc| row.permission == wc);
            if matches {
                for id in &row.label_ids {
                    if let Ok(uuid) = Uuid::parse_str(id.trim()) {
                        seen.insert(uuid);
                    }
                }
            }
        }
        seen.into_iter().collect()
    }
}

/// Per-record column withholding rules computed when a caller reads rows project-wide
/// but holds narrower label- or owned-scoped grants for specific sensitive columns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnWithholdingPlan {
    /// Columns restricted to rows carrying at least one of these label UUIDs (and not blocked).
    pub columns_kept_to_labels: HashMap<String, Vec<Uuid>>,
    /// Columns blocked on rows carrying any of these label UUIDs.
    pub columns_blocked_on_labels: HashMap<String, Vec<Uuid>>,
    /// Columns restricted to rows owned by caller (`user_id` or strictly grant-row `team_ids`).
    pub columns_kept_to_owners: HashMap<String, (Option<Uuid>, Vec<Uuid>)>,
    /// `@OwnerOnlyColumn` columns stripped whenever `row.userId != caller.user_id`.
    pub owner_only_columns: Vec<String>,
    /// Caller user UUID for `@OwnerOnlyColumn` checks.
    pub caller_user_id: Option<String>,
}

impl ColumnWithholdingPlan {
    /// Returns `true` when no columns need per-record withholding.
    pub fn is_empty(&self) -> bool {
        self.columns_kept_to_labels.is_empty()
            && self.columns_blocked_on_labels.is_empty()
            && self.columns_kept_to_owners.is_empty()
            && self.owner_only_columns.is_empty()
    }

    /// Adds `other`'s rules to this plan: a column kept back by either is kept back, on the
    /// labels and owners of both. Labels and teams belong to one project each, so a row of one
    /// project is weighed by that project's labels and teams alone; a column one project keeps
    /// and another does not is kept back in both.
    pub fn merge(&mut self, other: &ColumnWithholdingPlan) {
        fn add<T: PartialEq + Clone>(into: &mut Vec<T>, from: &[T]) {
            for item in from {
                if !into.contains(item) {
                    into.push(item.clone());
                }
            }
        }
        for (column, labels) in &other.columns_kept_to_labels {
            add(
                self.columns_kept_to_labels
                    .entry(column.clone())
                    .or_default(),
                labels,
            );
        }
        for (column, labels) in &other.columns_blocked_on_labels {
            add(
                self.columns_blocked_on_labels
                    .entry(column.clone())
                    .or_default(),
                labels,
            );
        }
        for (column, (user, teams)) in &other.columns_kept_to_owners {
            let entry = self
                .columns_kept_to_owners
                .entry(column.clone())
                .or_insert((*user, Vec::new()));
            entry.0 = entry.0.or(*user);
            add(&mut entry.1, teams);
        }
        add(&mut self.owner_only_columns, &other.owner_only_columns);
        if self.caller_user_id.is_none() {
            self.caller_user_id.clone_from(&other.caller_user_id);
        }
    }

    /// Strips withheld columns from `row` given the row's label IDs and owner user/team IDs.
    pub fn apply_to_row(
        &self,
        row: &mut Map<String, Value>,
        row_label_ids: &[Uuid],
        row_owner_user_ids: &[Uuid],
        row_owner_team_ids: &[Uuid],
    ) {
        for (col, blocked_labels) in &self.columns_blocked_on_labels {
            if row_label_ids.iter().any(|id| blocked_labels.contains(id)) {
                row.remove(col);
            }
        }
        for (col, allowed_labels) in &self.columns_kept_to_labels {
            let label_ok = row_label_ids.iter().any(|id| allowed_labels.contains(id));
            let owner_ok = self
                .columns_kept_to_owners
                .get(col)
                .is_some_and(|(uid, tids)| {
                    uid.is_some_and(|u| row_owner_user_ids.contains(&u))
                        || tids.iter().any(|t| row_owner_team_ids.contains(t))
                });
            if !label_ok && !owner_ok {
                row.remove(col);
            }
        }
        for (col, (uid, tids)) in &self.columns_kept_to_owners {
            if self.columns_kept_to_labels.contains_key(col) {
                continue;
            }
            let owner_ok = uid.is_some_and(|u| row_owner_user_ids.contains(&u))
                || tids.iter().any(|t| row_owner_team_ids.contains(t));
            if !owner_ok {
                row.remove(col);
            }
        }
        if !self.owner_only_columns.is_empty() {
            let row_uid = row
                .get("userId")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            let caller_uid = self
                .caller_user_id
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase());
            if row_uid != caller_uid || caller_uid.is_none() {
                for col in &self.owner_only_columns {
                    row.remove(col);
                }
            }
        }
    }
}

/// What a caller reads a table's records by, which a column read by fewer of their permissions is
/// weighed against.
struct ColumnReach<'a> {
    /// The rows that let the caller read the records.
    record_rows: Vec<&'a UserPermission>,
    /// Whether a permission every caller holds reads the records too.
    is_read_by_everyone: bool,
    /// Whether the records carry labels of their own.
    has_labels: bool,
    /// Whether a read by a grant scoped to Owned reaches every record: a model without owners, or
    /// one other records are set up with.
    owned_reads_every_record: bool,
    /// Who may change the records, of a model whose records have owners.
    owners_change_by: &'static [&'static str],
}

impl<'a> ColumnReach<'a> {
    fn of(table: &PgTableDescriptor, held: &'a HeldPermissions) -> Self {
        let read = DatabaseRequestType::Read;
        let readers = RbacEngine::table_permissions(table, read);
        Self {
            record_rows: held.matching_allow_rows(readers, operational_wildcard_for(table, read)),
            is_read_by_everyone: readers.iter().any(|&reader| {
                matches!(reader, "Public" | "CurrentUser")
                    && held.allowed_project_wide.contains(reader)
            }),
            has_labels: label_join_of(table).is_some(),
            owned_reads_every_record: !narrows_records(table, read),
            owners_change_by: if has_owners(table) {
                RbacEngine::table_permissions(table, DatabaseRequestType::Update)
            } else {
                &[]
            },
        }
    }

    /// Whether `granting`, the rows that let the caller read a column its `readers` read, read it
    /// on every record the caller reads - so nothing is left out of any
    /// (Node's `AccessControlPermission.getColumnsKeptToLabels` and `OwnedScopePermission
    /// .getColumnsKeptToOwners`):
    ///
    /// - a grant scoped to Owned that reads every record reads its columns there too, but for the
    ///   ones only those who may change the record read (a probe's key), which keep to its owners;
    /// - a record without labels of its own has none to weigh a grant by: it is read by the records
    ///   it names, and every grant that reads it there reads the column too.
    fn reads_wherever_the_record_is(&self, readers: &[&str], granting: &[&UserPermission]) -> bool {
        let is_kept_to_owners = self.owned_reads_every_record
            && granting.iter().all(|row| row.is_owned_scoped())
            && !self.owners_change_by.is_empty()
            && readers
                .iter()
                .all(|reader| self.owners_change_by.contains(reader));
        if is_kept_to_owners {
            return false;
        }
        (self.owned_reads_every_record && granting.iter().any(|row| row.is_owned_scoped()))
            || (!self.has_labels
                && !self.is_read_by_everyone
                && self.record_rows.iter().all(|row| granting.contains(row)))
    }
}

/// Result of running the full RBAC pipeline for a Read/Update/Delete query.
#[derive(Debug, Clone)]
pub struct RbacQueryResult {
    /// One or more scoped query branches (multiple for multi-tenant reads, ORed in SQL).
    pub branches: Vec<ScopedQueryBranch>,
    /// Per-record column withholding plan (populated for reads). For a read across projects,
    /// every project's plan at once ([`ColumnWithholdingPlan::merge`]): what a row whose project
    /// cannot be told is held to.
    pub withholding: ColumnWithholdingPlan,
    /// For a read across projects, each project's own plan, by project: a row is held to its
    /// own project's (Node's `getColumnsKeptToLabelsByProject`). A project that keeps no column
    /// back is not listed.
    pub withholding_by_tenant: Vec<(Uuid, ColumnWithholdingPlan)>,
}

impl RbacQueryResult {
    /// The plan a row of `tenant` is held to: its project's own in a read across projects, else
    /// the read's.
    pub fn withholding_of(&self, tenant: Option<Uuid>) -> Option<&ColumnWithholdingPlan> {
        if self.withholding_by_tenant.is_empty() {
            return Some(&self.withholding);
        }
        match tenant {
            Some(tenant) => self
                .withholding_by_tenant
                .iter()
                .find(|(id, _)| *id == tenant)
                .map(|(_, plan)| plan),
            None => Some(&self.withholding),
        }
    }
}

/// The caller's projects a read across projects asks, of the ones its filter on the tenant
/// column names (Node's `TenantPermission.getProjectsTheFilterKeeps`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProjectsKept {
    /// Those of these ids (lower case).
    Only(HashSet<String>),
    /// All but these ids (lower case).
    AllBut(HashSet<String>),
}

impl ProjectsKept {
    /// Whether the read asks project `tenant`.
    fn keeps(&self, tenant: &str) -> bool {
        let tenant = tenant.trim().to_ascii_lowercase();
        match self {
            Self::Only(ids) => ids.contains(&tenant),
            Self::AllBut(ids) => !ids.contains(&tenant),
        }
    }
}

/// Returns the sorted, deduplicated lowercase member project IDs for a master admin's
/// multi-tenant read (`#14496`), omitting projects awaiting SSO sign-in on non-`Project` tables.
fn master_admin_member_project_ids(
    table: &PgTableDescriptor,
    props: &InteractionProps,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut projects: Vec<String> = Vec::new();
    let mut push_project = |raw: &str| {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return;
        }
        if table.table_name != "Project"
            && props
                .tenant_access(&lower)
                .is_some_and(|access| access.is_sso_sign_in_awaited)
        {
            return;
        }
        if seen.insert(lower.clone()) {
            projects.push(lower);
        }
    };
    if let Some(ref global) = props.user_global_access_permission {
        for pid in &global.project_ids {
            push_project(pid);
        }
    } else {
        for pid in props.user_tenant_access_permission.keys() {
            push_project(pid);
        }
    }
    projects.sort();
    projects
}

/// What a read across projects asks of the tenant column, worked out on each project's id as the
/// database works it out on the column: such a read is answered with a query per project, each
/// naming its project in that column, which would replace the filter. It only ever narrows: a
/// read of a project the caller is not in asks no project at all. `IncludesAll` on a column of one
/// id keeps any of its ids, `EqualToOrNull` its one id, `NotEqualOrNull` every other and
/// `IncludesNoneOrNull` every one but its ids; no record's tenant column is empty, so the "or
/// empty" half never adds a project. A filter that cannot be worked out on an id - a text search,
/// a range - is refused, never dropped.
fn projects_the_filter_keeps(
    table: &PgTableDescriptor,
    filter: &Value,
) -> Result<ProjectsKept, DbError> {
    let refusal = || {
        DbError::BadData(format!(
            "A read of {} across projects can filter the project only by its ID or a list of IDs. Please pass the project ID in the 'tenantid' header to read one project.",
            table.plural_name.to_lowercase()
        ))
    };
    // An id as the database compares it: a uuid, whatever its case.
    let id_of = |value: &Value| -> Option<String> {
        match value {
            Value::String(id) => Some(id.trim().to_ascii_lowercase()),
            Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
                map.get("value")
                    .and_then(Value::as_str)
                    .map(|id| id.trim().to_ascii_lowercase())
            }
            _ => None,
        }
    };
    let ids_of = |value: Option<&Value>| -> Result<HashSet<String>, DbError> {
        match value {
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| id_of(value).ok_or_else(refusal))
                .collect(),
            _ => Err(refusal()),
        }
    };
    let operator = match filter {
        Value::Null => return Ok(ProjectsKept::Only(HashSet::new())),
        Value::Object(map) => map.get("_type").and_then(Value::as_str),
        _ => None,
    };
    let value = filter.get("value");
    match operator {
        None => Ok(ProjectsKept::Only(HashSet::from_iter([
            id_of(filter).ok_or_else(refusal)?
        ]))),
        Some("ObjectID") => Ok(ProjectsKept::Only(HashSet::from_iter([
            id_of(filter).ok_or_else(refusal)?
        ]))),
        Some("NotNull") => Ok(ProjectsKept::AllBut(HashSet::new())),
        Some("IsNull") => Ok(ProjectsKept::Only(HashSet::new())),
        Some("EqualTo" | "EqualToOrNull") => Ok(ProjectsKept::Only(HashSet::from_iter([value
            .and_then(id_of)
            .ok_or_else(refusal)?]))),
        Some("NotEqual" | "NotEqualOrNull") => {
            Ok(ProjectsKept::AllBut(HashSet::from_iter([value
                .and_then(id_of)
                .ok_or_else(refusal)?])))
        }
        Some("Includes" | "IncludesAll") => Ok(ProjectsKept::Only(ids_of(value)?)),
        Some("IncludesNone" | "IncludesNoneOrNull") => Ok(ProjectsKept::AllBut(ids_of(value)?)),
        Some(_) => Err(refusal()),
    }
}

/// Result of running `CreatePermission` on an insert payload.
#[derive(Debug, Clone)]
pub struct RbacCreateResult {
    /// Sanitized payload ready for insert (with tenant column pinned and server-owned fields stripped).
    pub data: Map<String, Value>,
    /// Field names stripped because only OneUptime writes them (emitted via `X-OneUptime-Fields-Left-Out`).
    pub fields_left_out: Vec<String>,
}

/// Result of running `UpdatePermission` on an update payload.
#[derive(Debug, Clone)]
pub struct RbacUpdateResult {
    /// Scoped query branches ensuring the caller can only modify permitted records.
    pub branches: Vec<ScopedQueryBranch>,
    /// Validated update payload.
    pub data: Map<String, Value>,
}

/// What a project whose subscription is unpaid is told (Node's
/// `BillingPermissions.checkBillingPermissions`).
pub const SUBSCRIPTION_UNPAID_MESSAGE: &str = "Your current subscription is in an unpaid state. Looks like your payment method failed. Please add a new payment method in Project Settings > Billing and Invoices > Invoices to pay unpaid invoices.";

/// What a caller is told when billing is enabled and their project's plan cannot be confirmed
/// (Node's `CallerPlan.PLAN_UNKNOWN_MESSAGE`, #14072).
pub const PLAN_UNKNOWN_MESSAGE: &str = "OneUptime could not confirm which plan this project is on, so nothing was changed. Please try again in a moment.";

/// What a project below `plan` is told (Node's `getPlanRequiredMessage`).
pub fn plan_required_message(plan: PlanType) -> String {
    format!(
        "This feature needs the {} plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.",
        plan.as_str()
    )
}

/// Synchronous Enterprise Edition & license write gate checked by
/// [`RbacEngine::check_edition_permissions`] (Node's `EditionPermissions` ->
/// `EnterpriseEdition.assertFeatureAvailableSync`).
///
/// Kept behind a trait in `ou-db-pg` so core crates never depend on `ee/`, while
/// `ou-app` wires the live cached `EnterpriseLicenseSnapshot` (failing closed on
/// lapsed/missing licenses with `402 PaymentRequired` and Node's exact Community
/// vs License refusal messages).
pub trait EditionWriteGate: Send + Sync + std::fmt::Debug {
    /// Checks whether a create or non-tighten-only update on an Enterprise-gated
    /// table (`@TableEditionAccessControl`) is permitted.
    fn check_table_write(&self, table_name: &str) -> Result<(), DbError>;

    /// Checks whether setting any Enterprise-gated column in `data` on `table_name`
    /// is permitted (clearing a column to its default is always allowed).
    fn check_column_writes(
        &self,
        table_name: &str,
        data: &Map<String, Value>,
    ) -> Result<(), DbError>;
}

/// Complete RBAC evaluator holding optional billing plan gate configuration.
#[derive(Debug, Clone, Default)]
pub struct RbacEngine {
    /// Billing plan gate registry (`@TableBillingAccessControl`).
    pub billing_gates: BillingPlanGateRegistry,
    /// Node's `IsBillingEnabled` (`BILLING_ENABLED`): whether this install is OneUptime's
    /// hosted service, which bills its projects. Off unless the app turns it on.
    pub is_billing_enabled: bool,
    /// Optional live Enterprise Edition / license write gate (wired by `ou-app`).
    pub edition_gate: Option<Arc<dyn EditionWriteGate>>,
}

impl RbacEngine {
    /// Creates an `RbacEngine` with default OneUptime billing gates.
    pub fn new() -> Self {
        Self::default()
    }

    /// The engine of an install that bills its projects (`BILLING_ENABLED`), or not.
    pub fn with_billing_enabled(mut self, is_billing_enabled: bool) -> Self {
        self.is_billing_enabled = is_billing_enabled;
        self
    }

    /// Attaches the live Enterprise Edition / license write gate (`EditionPermissions`).
    pub fn with_edition_gate(mut self, gate: Arc<dyn EditionWriteGate>) -> Self {
        self.edition_gate = Some(gate);
        self
    }

    /// Converts an authorization refusal into `401 NotAuthenticated` for anonymous callers.
    fn deny(&self, props: &InteractionProps, message: String) -> DbError {
        if props.is_anonymous() {
            DbError::NotAuthenticated(message)
        } else {
            DbError::NotAuthorized(message)
        }
    }

    /// Returns the accepted table-level permissions for `(table, op)`.
    pub fn table_permissions(
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
    ) -> &'static [&'static str] {
        match op {
            DatabaseRequestType::Create => table.create_permissions(),
            DatabaseRequestType::Read => table.read_permissions(),
            DatabaseRequestType::Update => table.update_permissions(),
            DatabaseRequestType::Delete => table.delete_permissions(),
        }
    }

    /// Returns the accepted column-level permissions for `(col, op)`.
    pub fn column_permissions(
        col: &PgColumnDescriptor,
        op: DatabaseRequestType,
    ) -> &'static [&'static str] {
        match op {
            DatabaseRequestType::Create => col.create_permissions(),
            DatabaseRequestType::Read => col.read_permissions(),
            DatabaseRequestType::Update => col.update_permissions(),
            DatabaseRequestType::Delete => &[],
        }
    }

    /// Checks `EditionPermissions` (`@TableEditionAccessControl` and enterprise-gated columns).
    /// Enforced even for `is_master_admin` (bypassed only by `is_root`, or when billing is
    /// enabled where plan gates apply instead).
    pub fn check_edition_permissions(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        write_data: Option<&Map<String, Value>>,
    ) -> Result<(), DbError> {
        if props.is_root || !op.is_write() || op == DatabaseRequestType::Delete {
            return Ok(());
        }
        // On OneUptime Cloud / billing-enabled deployments, plan gates enforce these
        // features instead (matching Node's `EditionPermission.ts`).
        if self.is_billing_enabled && self.edition_gate.is_some() {
            return Ok(());
        }

        if table.requires_enterprise {
            let is_tighten_only =
                op == DatabaseRequestType::Update
                    && matches!(table.table_name, "ProjectSCIM" | "StatusPageSCIM")
                    && write_data.is_some_and(|data| {
                        data.len() == 1
                            && data.get("bearerToken").and_then(Value::as_str).is_some_and(
                                |token| token.trim().len() >= MIN_ROTATED_SCIM_BEARER_TOKEN_LENGTH,
                            )
                    });
            if !is_tighten_only {
                if let Some(gate) = &self.edition_gate {
                    gate.check_table_write(table.table_name)?;
                } else if !props.is_enterprise_edition {
                    return Err(DbError::PaymentRequired(format!(
                        "{} requires an active OneUptime Enterprise Edition license to {}.",
                        table.singular_name,
                        op.verb()
                    )));
                }
            }
        }

        if let (Some(gate), Some(data)) = (&self.edition_gate, write_data) {
            gate.check_column_writes(table.table_name, data)?;
        }

        Ok(())
    }

    /// Checks `BillingPermission` (unpaid subscription + plan tier gate + downgrade-leftovers rule),
    /// refusing in Node's words.
    pub fn check_billing_permissions(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        update_data: Option<&Map<String, Value>>,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        if props.is_subscription_unpaid && !table.allow_access_if_subscription_is_unpaid {
            return Err(DbError::PaymentRequired(
                SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
            ));
        }
        let Some(gate) = self.billing_gates.get(table.table_name) else {
            return Ok(());
        };
        let Some(required_plan) = gate.required_for(op) else {
            return Ok(());
        };
        let allowed_below_plan = match op {
            DatabaseRequestType::Read => {
                self.billing_gates.is_readable_below_plan(table.table_name)
            }
            DatabaseRequestType::Delete => !self.billing_gates.delete_stays_gated(table.table_name),
            DatabaseRequestType::Update => is_disable_only_update(update_data),
            DatabaseRequestType::Create => false,
        };
        let Some(current_plan) = props.current_plan else {
            // Fail closed when billing is enabled for a tenant write/read reaching a non-Free plan
            // gate without plan metadata (Node's `CallerPlan.assertPlanKnown`, #14072).
            if self.is_billing_enabled
                && props.normalized_tenant_id().is_some()
                && !PlanType::Free.satisfies(required_plan)
                && !allowed_below_plan
            {
                return Err(DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
            }
            // Self-hosted / billing-disabled installations without plan metadata pass through.
            return Ok(());
        };
        if current_plan.satisfies(required_plan) {
            return Ok(());
        }
        // Downgrade leftovers (`PlanGatedTable.ts`): allow reading `readableBelowPlan` tables,
        // deleting unless `deleteStaysGated`, and disable-only updates (`isEnabled = false`).
        if allowed_below_plan {
            return Ok(());
        }
        Err(DbError::PaymentRequired(plan_required_message(
            required_plan,
        )))
    }

    /// Checks `@ColumnBillingAccessControl` on a written column, honoring
    /// `PlanGatedColumnDefault` (writing a column's default value switches a
    /// paid feature off and needs no plan).
    pub fn check_column_billing_permission(
        &self,
        table: &PgTableDescriptor,
        col: &PgColumnDescriptor,
        val: &Value,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let Some(gate) = self.billing_gates.get_column(table.table_name, col.name) else {
            return Ok(());
        };
        let Some(required_plan) = gate.required_for(op) else {
            return Ok(());
        };
        if matches!(
            op,
            DatabaseRequestType::Create | DatabaseRequestType::Update
        ) && is_plan_gated_column_default(col, val)
        {
            return Ok(());
        }
        let Some(current_plan) = props.current_plan else {
            if self.is_billing_enabled
                && props.normalized_tenant_id().is_some()
                && !PlanType::Free.satisfies(required_plan)
            {
                return Err(DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
            }
            return Ok(());
        };
        if current_plan.satisfies(required_plan) {
            return Ok(());
        }
        Err(DbError::PaymentRequired(plan_required_message(
            required_plan,
        )))
    }

    /// Checks `PublicPermission` (anonymous login gate & read-only credential write block).
    pub fn check_public_and_credential_rules(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        if props.is_read_only_credential && op.is_write() {
            return Err(DbError::NotAuthorized(
                "This credential has read-only access and cannot perform write operations."
                    .to_string(),
            ));
        }
        // Node's condition (PublicPermission.isRefusedAsNotSignedIn): no
        // person (no userId), and no project principal without one either:
        // an API key or a workflow step is signed in though not as a person,
        // and its permission rows decide the rest.
        let is_project_principal_without_person =
            matches!(props.user_type, UserType::Api | UserType::Workflow);
        if props.user_id.is_none() && !is_project_principal_without_person {
            let table_perms = Self::table_permissions(table, op);
            if !table_perms.contains(&"Public") {
                // Node's words (PublicPermission.checkIfUserIsLoggedIn), which
                // name an API key as well as a session.
                return Err(DbError::NotAuthenticated(format!(
                    "Authenticated user or a valid API key is needed to {} record of {}.",
                    op.verb(),
                    table.singular_name
                )));
            }
        }
        Ok(())
    }

    /// Builds `HeldPermissions` for `props` in `tenant_id` (combining global + tenant rows).
    pub fn held_permissions_for(
        props: &InteractionProps,
        tenant_id: Option<&str>,
    ) -> HeldPermissions {
        let mut globals = props
            .user_global_access_permission
            .as_ref()
            .map(|g| g.global_permissions.clone())
            .unwrap_or_default();

        if props.is_anonymous() {
            globals.push("Public".to_string());
        } else {
            // Authenticated users always hold CurrentUser / Public / User baseline markers when applicable
            if !globals.iter().any(|g| g == "Public") {
                globals.push("Public".to_string());
            }
            if props.user_id.is_some() && !globals.iter().any(|g| g == "CurrentUser") {
                globals.push("CurrentUser".to_string());
            }
        }

        let rows: Vec<UserPermission> = tenant_id
            .and_then(|tid| props.tenant_access(tid))
            .map(|t| t.permissions.clone())
            .unwrap_or_default();

        HeldPermissions::from_rows(&rows, &globals)
    }

    /// Checks table-level Allow permission (`TablePermission.checkTableLevelPermissions`).
    fn check_table_allow_permission(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let accepted = Self::table_permissions(table, op);
        let wildcard = operational_wildcard_for(table, op);
        if !held.is_granted_any(accepted, wildcard) {
            return Err(self.deny(
                props,
                missing_table_permission_refusal(table, op, accepted, None),
            ));
        }
        Ok(())
    }

    /// Checks table-level unlabelled Block permissions (`TablePermission.checkTableLevelBlockPermissions`).
    fn check_table_block_permission(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let accepted = Self::table_permissions(table, op);
        if let Some(msg) = find_table_block_refusal(held, accepted, op, table.singular_name) {
            return Err(self.deny(props, msg));
        }
        Ok(())
    }

    /// Checks Read-for-Write on Update and Delete (`TablePermission.checkTableLevelReadForWrite`).
    fn check_table_read_for_write(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        if !matches!(
            op,
            DatabaseRequestType::Update | DatabaseRequestType::Delete
        ) {
            return Ok(());
        }
        let read_accepted = table.read_permissions();
        let read_wc = operational_wildcard_for(table, DatabaseRequestType::Read);
        if let Some((blocked_perm, teams)) = held.find_table_wide_block(read_accepted) {
            let title = permission_display_title(&blocked_perm);
            let team_refs: Vec<&str> = teams.iter().map(String::as_str).collect();
            return Err(self.deny(
                props,
                format!(
                    "You are not authorized to {} {} because you may not read it: {}.",
                    op.verb(),
                    table.singular_name,
                    block_refusal_clause(title, &team_refs)
                ),
            ));
        }
        if !held.is_granted_any(read_accepted, read_wc) {
            return Err(self.deny(
                props,
                missing_table_permission_refusal(
                    table,
                    op,
                    read_accepted,
                    Some("changing or deleting a record needs permission to read it too"),
                ),
            ));
        }
        Ok(())
    }

    /// Checks table-level Allow/Block permissions, including operational wildcard and Read-for-Write,
    /// refusing in Node's exact `PermissionRefusalUtil` sentences (#13941, #14173).
    pub fn check_table_permission(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        if op == DatabaseRequestType::Create {
            self.check_table_block_permission(table, props, op, held)?;
            return self.check_table_allow_permission(table, props, op, held);
        }
        self.check_table_allow_permission(table, props, op, held)?;
        self.check_table_block_permission(table, props, op, held)?;
        self.check_table_read_for_write(table, props, op, held)
    }

    /// Evaluates full Read / Update / Delete permissions, tenant pinning, multi-tenant fan-out,
    /// label/owned record scope, `@CanAccessIfCanReadOn` parent inheritance, query/select/sort checks,
    /// and per-record column withholding.
    #[allow(clippy::too_many_arguments)]
    pub fn check_query_permissions(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
        op: DatabaseRequestType,
        update_data: Option<&Map<String, Value>>,
    ) -> Result<RbacQueryResult, DbError> {
        // Edition gate applies to master admin too (bypassed only by root).
        self.check_edition_permissions(table, props, op, update_data)?;

        // Root & Master Admin bypass RBAC, keeping to the project the request names, whatever
        // project the query names (Node's PermissionUtil.addTenantScopeToQueryAsRoot).
        // For a multi-tenant request by a master admin (not internal root), scope strictly to
        // the caller's own member projects (`user_global_access_permission.project_ids`) — or
        // their own user column on `@AllowUserQueryWithoutTenant` tables like `TeamMember` for
        // pending project invitations — so cross-project Dashboard reads (bell, Active Incidents,
        // project picker) never leak records from projects the master admin does not belong to
        // (#14496). Admin Dashboard requests omit `is-multi-tenant-query` and remain instance-wide.
        if props.is_root || props.is_master_admin {
            if props.is_master_admin && !props.is_root && props.is_multi_tenant_request {
                if table.allow_user_query_without_tenant {
                    if let (Some(user_col), Some(uid)) = (
                        current_user_column(table.table_name),
                        props.user_id.as_deref(),
                    ) {
                        let mut q = raw_query.clone();
                        q.insert(user_col.to_string(), Value::String(uid.to_string()));
                        return Ok(RbacQueryResult {
                            branches: vec![ScopedQueryBranch {
                                query: q,
                                scope_predicates: Vec::new(),
                            }],
                            withholding: ColumnWithholdingPlan::default(),
                            withholding_by_tenant: Vec::new(),
                        });
                    }
                }
                if let Some(tc) = table.tenant_column {
                    let mut q = raw_query.clone();
                    let kept = match q.remove(tc) {
                        Some(filter) => Some(projects_the_filter_keeps(table, &filter)?),
                        None => None,
                    };
                    let mut member_projects = master_admin_member_project_ids(table, props);
                    if let Some(ref kept) = kept {
                        member_projects.retain(|pid| kept.keeps(pid));
                    }
                    let branches = if member_projects.is_empty() {
                        vec![ScopedQueryBranch {
                            query: q,
                            scope_predicates: vec![ScopePredicate::False],
                        }]
                    } else {
                        member_projects
                            .into_iter()
                            .map(|pid| {
                                let mut branch_q = q.clone();
                                branch_q.insert(tc.to_string(), Value::String(pid));
                                ScopedQueryBranch {
                                    query: branch_q,
                                    scope_predicates: Vec::new(),
                                }
                            })
                            .collect()
                    };
                    return Ok(RbacQueryResult {
                        branches,
                        withholding: ColumnWithholdingPlan::default(),
                        withholding_by_tenant: Vec::new(),
                    });
                }
            }
            let mut q = raw_query.clone();
            if !props.is_multi_tenant_request {
                if let (Some(tc), Some(tid)) = (table.tenant_column, props.normalized_tenant_id()) {
                    q.insert(tc.to_string(), Value::String(tid));
                }
            }
            return Ok(RbacQueryResult {
                branches: vec![ScopedQueryBranch {
                    query: q,
                    scope_predicates: Vec::new(),
                }],
                withholding: ColumnWithholdingPlan::default(),
                withholding_by_tenant: Vec::new(),
            });
        }

        // 1. Public & read-only credential gate
        self.check_public_and_credential_rules(table, props, op)?;

        // 2. Multi-tenant writes are refused with 400 BadData — except on tables that allow
        // user-scoped operations without a tenant (`@AllowUserQueryWithoutTenant`, e.g.
        // `TeamMember` for accepting or declining pending project invitations with
        // `is-multi-tenant-query: true`). Matching Node's `TenantPermission.addTenantScopeToQuery`
        // branch order, such writes drop `tenant_id` so the caller holds only global/CurrentUser
        // permissions and `check_single_tenant_query` strictly pins the query to `props.user_id`.
        if props.is_multi_tenant_request && op.is_write() {
            if table.is_multi_tenant_query_allowed
                && table.allow_user_query_without_tenant
                && props.user_id.is_some()
                && current_user_column(table.table_name).is_some()
            {
                let mut tenantless = props.clone();
                tenantless.is_multi_tenant_request = false;
                tenantless.tenant_id = None;
                return self.check_single_tenant_query(
                    table,
                    raw_query,
                    raw_select,
                    raw_sort,
                    &tenantless,
                    op,
                    update_data,
                );
            }
            return Err(DbError::BadData(
                "Multi-tenant queries are not allowed for write operations.".to_string(),
            ));
        }

        // 3. Multi-tenant Read fan-out across accessible projects
        if props.is_multi_tenant_request {
            return self.check_multi_tenant_read(table, raw_query, raw_select, raw_sort, props);
        }

        // 4. Single-tenant / tenantless check
        self.check_single_tenant_query(
            table,
            raw_query,
            raw_select,
            raw_sort,
            props,
            op,
            update_data,
        )
    }

    fn check_multi_tenant_read(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
    ) -> Result<RbacQueryResult, DbError> {
        if !table.is_multi_tenant_query_allowed {
            return Err(DbError::BadData(format!(
                "Multi-tenant queries are not allowed on {}.",
                table.singular_name
            )));
        }

        // The read's own filter on the tenant column chooses among the caller's projects, and is
        // then left to each project's query, which names its project in that column (Node's
        // `TenantPermission.getProjectsTheFilterKeeps`).
        let mut query = raw_query.clone();
        let kept = match table.tenant_column.and_then(|tc| query.remove(tc)) {
            Some(filter) => Some(projects_the_filter_keeps(table, &filter)?),
            None => None,
        };

        let mut branches = Vec::new();
        let mut combined_withholding = ColumnWithholdingPlan::default();
        let mut withholding_by_tenant = Vec::new();
        let mut last_refusal = None;
        let mut tenants: Vec<(&String, &UserTenantAccessPermission)> =
            props.user_tenant_access_permission.iter().collect();
        tenants.sort_by(|a, b| a.0.cmp(b.0));

        for (tid, own_access) in tenants {
            if kept.as_ref().is_some_and(|kept| !kept.keeps(tid)) {
                continue;
            }
            // The lookup every check makes; a tenant the caller holds access in always has it.
            let access = props.tenant_access(tid).unwrap_or(own_access);
            // Skip projects awaiting SSO sign-in (except Project table itself so UI can show SSO prompt).
            if access.is_sso_sign_in_awaited && table.table_name != "Project" {
                continue;
            }
            let pinned = props.pinned_to_tenant(tid);
            match self.check_single_tenant_query(
                table,
                &query,
                raw_select,
                raw_sort,
                &pinned,
                DatabaseRequestType::Read,
                None,
            ) {
                Ok(res) => {
                    branches.extend(res.branches);
                    // Each project's rows are held to its own grants' columns.
                    if !res.withholding.is_empty() {
                        combined_withholding.merge(&res.withholding);
                        if let Ok(tenant) = validate_uuid(tid) {
                            withholding_by_tenant.push((tenant, res.withholding));
                        }
                    }
                }
                // A project whose grants refuse the read is left out, as one the caller may not
                // reach is.
                Err(refusal) => last_refusal = Some(refusal),
            }
        }

        // If user has CurrentUser-only access on a user-scoped table without tenants
        if branches.is_empty() && table.allow_user_query_without_tenant && props.user_id.is_some() {
            let mut tenantless = props.clone();
            tenantless.is_multi_tenant_request = false;
            tenantless.tenant_id = None;
            return self.check_single_tenant_query(
                table,
                raw_query,
                raw_select,
                raw_sort,
                &tenantless,
                DatabaseRequestType::Read,
                None,
            );
        }

        // No project lets the read through: refused with the last project's reason, as Node's
        // `TenantPermission.addTenantScopeToQuery` refuses it, never answered with nothing.
        if branches.is_empty() {
            return Err(DbError::NotAuthorized(match last_refusal {
                Some(refusal) => refusal.to_string(),
                None => format!("Does not have permission to read {}", table.singular_name),
            }));
        }

        Ok(RbacQueryResult {
            branches,
            withholding: combined_withholding,
            withholding_by_tenant,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn check_single_tenant_query(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
        op: DatabaseRequestType,
        update_data: Option<&Map<String, Value>>,
    ) -> Result<RbacQueryResult, DbError> {
        let mut query = raw_query.clone();
        let mut scope_predicates = Vec::new();
        let tenant_id = props.normalized_tenant_id();

        // Billing checks (unpaid + plan gate)
        self.check_billing_permissions(table, props, op, update_data)?;

        // Tenant isolation pin
        if let Some(tc) = table.tenant_column {
            if let Some(ref tid) = tenant_id {
                let tid_uuid = validate_uuid(tid)?;
                // Cross-tenant protection: if caller passed a DIFFERENT tenant in query, never widen!
                if let Some(existing_val) = query.get(tc) {
                    if let Ok(req_uuid) = extract_uuid(existing_val) {
                        if req_uuid != tid_uuid {
                            return Ok(RbacQueryResult {
                                branches: vec![ScopedQueryBranch {
                                    query,
                                    scope_predicates: vec![ScopePredicate::False],
                                }],
                                withholding: ColumnWithholdingPlan::default(),
                                withholding_by_tenant: Vec::new(),
                            });
                        }
                    }
                }
                query.insert(tc.to_string(), Value::String(tid_uuid.to_string()));
            } else if !table.allow_user_query_without_tenant
                && !Self::table_permissions(table, op).contains(&"Public")
            {
                return Err(self.deny(
                    props,
                    format!(
                        "A tenant/project ID is required to {} {}.",
                        op.verb(),
                        table.singular_name
                    ),
                ));
            }
        }

        let held = Self::held_permissions_for(props, tenant_id.as_deref());

        // Node's `BasePermission.checkPermissions` order (#14173):
        // 1. Table-level Allow check (`TablePermission.checkTableLevelPermissions`)
        self.check_table_allow_permission(table, props, op, &held)?;

        // 2. UserPermission self-scope (CurrentUser)
        self.apply_current_user_scope(table, props, op, &held, &mut query)?;

        // 3. QueryPermission (every queried column/relation, including tenant `projectId`, must be
        //    readable and unblocked; a blocked owner is refused here with `query on - projectId`)
        self.check_query_columns_permission(table, &query, props, &held)?;
        // A person's contact details only in their own rows, and no relation of a relation.
        check_owner_only_columns(table, &query, raw_select, raw_sort, props)?;
        if let Some(select) = raw_select {
            check_select_depth(table, select)?;
        }

        // 4. Table-level Block + Read-for-Write (`BasePermission.addRecordScopeToQuery`)
        self.check_table_block_permission(table, props, op, &held)?;
        self.check_table_read_for_write(table, props, op, &held)?;

        // Record Scope: Labelled Blocks + (Label Grants OR Owned Grants) + @CanAccessIfCanReadOn parent scope
        let record_preds = self.build_record_scope_predicates(table, props, op, &held)?;
        scope_predicates.extend(record_preds);
        // A filter on a column the caller reads on fewer of the records reaches only those.
        if op == DatabaseRequestType::Read {
            for pred in kept_columns::query_narrowing(table, &query, props, &held) {
                if !scope_predicates.contains(&pred) {
                    scope_predicates.push(pred);
                }
            }
        }
        // A write needs a read (Node's `ReadPermission.getNarrowingOperations`): an update's or a
        // delete's records are narrowed by the read's grants and blocks as well as by its own.
        if matches!(
            op,
            DatabaseRequestType::Update | DatabaseRequestType::Delete
        ) {
            let read = DatabaseRequestType::Read;
            for pred in self.build_record_scope_predicates(table, props, read, &held)? {
                if !scope_predicates.contains(&pred) {
                    scope_predicates.push(pred);
                }
            }
        }

        // SelectPermission & per-record column withholding
        let withholding = if let Some(sel) = raw_select {
            self.check_select_permission(table, sel, props, &held)?
        } else {
            self.compute_default_owner_only_withholding(table, props)
        };

        // SortValidator, and no order by a column the caller reads on fewer of the records than
        // the read reaches (Node's `checkSortOnColumnsKeptToOwners` and
        // `checkSortOnColumnsKeptToLabels`).
        if let Some(sort) = raw_sort {
            self.check_sort_permission(table, sort, props, &held)?;
            if op == DatabaseRequestType::Read {
                if let Some(refusal) = kept_columns::sort_refusal(table, sort, props, &held) {
                    return Err(self.deny(props, refusal));
                }
            }
        }

        Ok(RbacQueryResult {
            branches: vec![ScopedQueryBranch {
                query,
                scope_predicates,
            }],
            withholding,
            withholding_by_tenant: Vec::new(),
        })
    }

    /// Node's `TenantPermission.isAccessGrantedOnlyByCurrentUser`: `CurrentUser` is what lets
    /// the caller through `op` on `table`, and every other permission they hold for it is
    /// auto-granted too.
    fn is_granted_only_as_current_user(
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> bool {
        let accepted = Self::table_permissions(table, op);
        let roles: Vec<&str> = accepted
            .iter()
            .copied()
            .filter(|p| !AUTO_GRANTED_TENANT_PERMISSIONS.contains(p))
            .collect();
        accepted.contains(&"CurrentUser")
            && held.allowed.contains("CurrentUser")
            && !held.is_granted_any(&roles, None)
    }

    /// The column a caller let through only as themselves is kept to, and the user they are;
    /// refused as Node refuses a model that names no such column or a caller who is no user.
    fn current_user_scope(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(&'static str, Uuid), DbError> {
        let Some(column) = current_user_column(table.table_name) else {
            return Err(DbError::NotAuthorized(format!(
                "Current user scope is not configured for {}.",
                table.singular_name
            )));
        };
        let Some(user_id) = props.user_id.as_deref() else {
            return Err(DbError::NotAuthorized(format!(
                "A user session is required to {} {}.",
                op.verb(),
                table.singular_name
            )));
        };
        Ok((column, validate_uuid(user_id)?))
    }

    /// Node's `TenantPermission.addTenantScopeToQuery` and `addCurrentUserReadScopeToQuery`: a
    /// caller let through `op` only as themselves, or (for an update or a delete) who reads the
    /// table only as themselves, reaches only their own rows. A query that names another user,
    /// or names its user in any other way, is refused rather than quietly rewritten.
    fn apply_current_user_scope(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
        query: &mut Map<String, Value>,
    ) -> Result<(), DbError> {
        let writes_what_it_reads =
            matches!(
                op,
                DatabaseRequestType::Update | DatabaseRequestType::Delete
            ) && Self::is_granted_only_as_current_user(table, DatabaseRequestType::Read, held);
        if !writes_what_it_reads && !Self::is_granted_only_as_current_user(table, op, held) {
            return Ok(());
        }
        let (column, user_id) = Self::current_user_scope(table, props, op)?;
        if query
            .get(column)
            .is_some_and(|named| extract_uuid(named).ok() != Some(user_id))
        {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permission to access another user's {}.",
                table.singular_name
            )));
        }
        query.insert(column.to_string(), Value::String(user_id.to_string()));
        Ok(())
    }

    /// Node's `BasePermission.isHeldToParentRead`: whether the caller is held to the read of
    /// `parent`, the record `table`'s rows are read through (a note's incident), for `op`. Rows
    /// read through a parent are reached only by a caller who may read some of the parent's
    /// records: a permission on the rows alone reaches none of them, and a block with no labels
    /// on one of the parent's read permissions refuses as reading the parent's table would. On a
    /// model whose parent read is optional (`isParentReadOptional`), a caller who holds none of
    /// the parent's read permissions reads the rows by their own rule: not held (false). Root
    /// and master admin callers are left out by the callers, as Node's leave them out. The words
    /// name permissions as this crate's other refusals do: Node's permission titles are not
    /// ported.
    pub fn is_held_to_parent_read(
        &self,
        table: &PgTableDescriptor,
        parent: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<bool, DbError> {
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        self.check_parent_read(table, parent, props, op, &held)
    }

    /// `is_held_to_parent_read`, of what the caller holds.
    fn check_parent_read(
        &self,
        table: &PgTableDescriptor,
        parent: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<bool, DbError> {
        let parent_read = parent.read_permissions();
        if let Some((blocked, teams)) = held.find_table_wide_block(parent_read) {
            let title = permission_display_title(&blocked);
            let team_refs: Vec<&str> = teams.iter().map(String::as_str).collect();
            return Err(self.deny(
                props,
                format!(
                    "You are not authorized to {} {}. It is read through its {}, and {}.",
                    op.verb(),
                    table.singular_name,
                    parent.singular_name,
                    block_refusal_clause(title, &team_refs)
                ),
            ));
        }
        let wildcard = operational_wildcard_for(parent, DatabaseRequestType::Read);
        if held.is_granted_any(parent_read, wildcard) {
            return Ok(true);
        }
        if is_parent_read_optional(table.table_name) {
            return Ok(false);
        }
        let titles: Vec<&str> = parent_read
            .iter()
            .filter_map(|perm| permission_title(perm))
            .collect();
        Err(self.deny(
            props,
            format!(
                "You do not have permissions to {} {}. It is read through its {}, and you need one of these permissions to read {}: {}",
                op.verb(),
                table.singular_name,
                parent.singular_name,
                parent.plural_name,
                titles.join(", ")
            ),
        ))
    }

    /// Builds RBAC record-level `ScopePredicate`s:
    /// - Labelled Blocks (always ANDed)
    /// - Label Grants OR Owned Grants (strictly using grant-row `team_id`s!): an Owned grant
    ///   reaches the records the caller or the grant rows' teams own, of the kind itself or of the
    ///   parent a model takes its owners from, where the Owned scope narrows the operation on the
    ///   model's records (Node's `OwnedScopePermission.narrowsRecords`), and every record where it
    ///   does not
    /// - `@CanAccessIfCanReadOn` parent inheritance
    pub fn build_record_scope_predicates(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<Vec<ScopePredicate>, DbError> {
        let mut predicates = Self::own_record_scope_predicates(table, props, op, held);

        // 3. @CanAccessIfCanReadOn parent inheritance (every parent a rule names is a table).
        let parent = parent_access_rule(table).and_then(|rule| {
            find_table(&rule.parent_table).map(|parent_table| (rule, parent_table))
        });
        if let Some((parent_rule, parent_table)) = parent {
            self.check_parent_read(table, parent_table, props, op, held)?;
            let parent_preds = self.build_record_scope_predicates(
                parent_table,
                props,
                DatabaseRequestType::Read,
                held,
            )?;
            predicates.extend(parent_condition(table, &parent_rule, parent_preds));
            // Node's `BasePermission.addParentAccessToQuery`: an update also keeps to the parents
            // the caller may update - their update grants on the parent's table limited to
            // labels or to owned records, and their blocks with labels on updating it.
            if op == DatabaseRequestType::Update {
                let update_preds = Self::own_record_scope_predicates(parent_table, props, op, held);
                predicates.extend(parent_condition(table, &parent_rule, update_preds));
            }
        }

        // A list of parents (an announcement's status pages): the rows on one the caller reads,
        // and on none their block on reading the parents takes away (Node's `ReadPermission
        // .addParentBlockedLabelsToQuery`, and the read of the relation) - and on an update, on
        // one the caller may update, and on none their block on updating them takes away.
        let list = parent_list_rule(table).and_then(|rule| {
            find_table(&rule.parent_table).map(|parent_table| (rule, parent_table))
        });
        if let Some((list, parent_table)) = list {
            self.check_parent_read(table, parent_table, props, op, held)?;
            let read = DatabaseRequestType::Read;
            let read_preds = self.build_record_scope_predicates(parent_table, props, read, held)?;
            predicates.extend(list_conditions(&list, read_preds));
            if op == DatabaseRequestType::Update {
                let update_preds = Self::own_record_scope_predicates(parent_table, props, op, held);
                predicates.extend(list_conditions(&list, update_preds));
            }
        }

        Ok(predicates)
    }

    /// Node's record scope of `op` on `table`'s own records (`BasePermission.addRecordScopeToQuery`
    /// before its parent's access): blocks with labels, and the grants limited to labels or to
    /// owned records - leaving out the record a model is read through, which
    /// [`Self::build_record_scope_predicates`] adds.
    pub(crate) fn own_record_scope_predicates(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Vec<ScopePredicate> {
        let accepted = Self::table_permissions(table, op);
        let wildcard = operational_wildcard_for(table, op);
        Self::record_scope_predicates_by(table, props, op, held, (accepted, wildcard))
    }

    /// [`Self::own_record_scope_predicates`], by the grants and blocks of `accepted` and of
    /// `wildcard`: the table's own, or those of a column held to a read of its own.
    pub(crate) fn record_scope_predicates_by(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
        by: (&[&str], Option<&str>),
    ) -> Vec<ScopePredicate> {
        let mut predicates = Self::blocked_label_predicates(table, held, by);
        predicates.extend(Self::grant_predicates(table, props, op, held, by));
        predicates
    }

    /// What blocks with labels leave, whatever the grants reach: the records carrying none of the
    /// blocked labels - a model's own labels, or, for a model without labels, those of the records
    /// its rows belong to or name (Node's `ReadPermission.addLabelBlockToQuery`).
    fn blocked_label_predicates(
        table: &PgTableDescriptor,
        held: &HeldPermissions,
        (accepted, wildcard): (&[&str], Option<&str>),
    ) -> Vec<ScopePredicate> {
        let blocked_ids = held.matching_labelled_block_ids(accepted, wildcard);
        if blocked_ids.is_empty() {
            return Vec::new();
        }
        match label_join_of(table) {
            Some((join_table, source_fk, target_fk)) => vec![ScopePredicate::NotHasAnyLabel {
                join_table,
                source_fk,
                target_fk,
                label_ids: blocked_ids,
            }],
            None => blocked_labels_condition_for_unlabelled(table, &blocked_ids),
        }
    }

    /// Node's `CreatePermission.reachesRecordsOfNoParent`: whether the caller reaches, of the rows
    /// read through `table`'s records, those that name none - their read of the records is
    /// limited neither to labels nor to the ones they or their teams own. Blocks with labels take
    /// away only the records carrying them.
    pub(crate) fn reads_records_of_no_parent(
        table: &PgTableDescriptor,
        props: &InteractionProps,
    ) -> bool {
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        let read = DatabaseRequestType::Read;
        let by = (
            Self::table_permissions(table, read),
            operational_wildcard_for(table, read),
        );
        Self::grant_predicates(table, props, read, &held, by).is_empty()
    }

    /// What the grants of `op` among `accepted` and `wildcard` reach, when none reaches the whole
    /// project: the records carrying one of the labels some are limited to, and the records the
    /// caller or the teams of those scoped to Owned own.
    fn grant_predicates(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
        (accepted, wildcard): (&[&str], Option<&str>),
    ) -> Vec<ScopePredicate> {
        let mut predicates = Vec::new();
        predicates.extend(metric_catalogue_scope(table, props, op, held));

        // If table has an access_control_column (e.g. "labels"), resolve its join table
        let label_join = label_join_of(table);

        // Check if any matching allow row is project-wide (or global CurrentUser/Public)
        let matching_rows = held.matching_allow_rows(accepted, wildcard);
        let has_global_allow = accepted.iter().any(|&p| {
            matches!(p, "Public" | "CurrentUser") && held.allowed_project_wide.contains(p)
        });
        // A grant scoped to Owned reaches every record of an operation the scope narrows nothing
        // of: a model without owners, or a read of one other records are set up with.
        let owned_reaches_everything =
            !narrows_records(table, op) && matching_rows.iter().any(|r| r.is_owned_scoped());
        let has_project_wide = has_global_allow
            || owned_reaches_everything
            || matching_rows.iter().any(|r| r.is_project_wide());

        if !has_project_wide && !matching_rows.is_empty() {
            let mut positive_branches = Vec::new();
            let mut label_reaches_everything = false;

            // 2a. Label grants: on the record's own labels, or - on a model without labels -
            // Node's `ReadPermission.getGrantedLabelsCondition`: narrow by parent/labelled FKs,
            // or reach the whole table when the table has nothing to do with labels (#14487).
            let granted_labels: BTreeSet<Uuid> = matching_rows
                .iter()
                .filter(|row| row.is_limited_to_labels())
                .flat_map(|row| &row.label_ids)
                .filter_map(|lid| Uuid::parse_str(lid.trim()).ok())
                .collect();
            if !granted_labels.is_empty() {
                let label_ids: Vec<Uuid> = granted_labels.into_iter().collect();
                match &label_join {
                    Some((jt, src, dst)) => positive_branches.push(ScopePredicate::HasAnyLabel {
                        join_table: jt.clone(),
                        source_fk: src.clone(),
                        target_fk: dst.clone(),
                        label_ids,
                    }),
                    None => match granted_labels_condition_for_unlabelled(table, &label_ids) {
                        Some(pred) => positive_branches.push(pred),
                        None => label_reaches_everything = true,
                    },
                }
            }

            if !label_reaches_everything {
                // 2b. Owned grants — STRICTLY using team_ids from the Owned grant rows themselves!
                let owned_rows: Vec<&&UserPermission> = matching_rows
                    .iter()
                    .filter(|r| r.is_owned_scoped())
                    .collect();
                if !owned_rows.is_empty() {
                    let user_uuid = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s.trim()).ok());
                    let mut grant_team_ids = BTreeSet::new();
                    for row in owned_rows {
                        if let Some(tid) = row.team_id.as_deref() {
                            if let Ok(uuid) = Uuid::parse_str(tid.trim()) {
                                grant_team_ids.insert(uuid);
                            }
                        }
                    }
                    positive_branches.push(owned_records_condition(
                        table,
                        props,
                        user_uuid,
                        grant_team_ids.into_iter().collect(),
                    ));
                }

                match positive_branches.len() {
                    0 => {
                        // Labelled table with only invalid/empty label UUIDs: reaches no record.
                        predicates.push(ScopePredicate::False);
                    }
                    1 => predicates.extend(positive_branches),
                    _ => {
                        predicates.push(ScopePredicate::Or(positive_branches));
                    }
                }
            }
        }

        predicates
    }

    /// Validates that every column/relation referenced in `query` is readable by caller
    /// and never filters on secret, hashed, encrypted, or shown-once columns.
    pub fn check_query_columns_permission(
        &self,
        table: &PgTableDescriptor,
        query: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let retired = sanitize_retired_query(table, query);

        for (key, val) in &retired.query {
            // Composite operators
            if let Some(tag) = val
                .as_object()
                .and_then(|m| m.get("_type"))
                .and_then(Value::as_str)
            {
                match tag {
                    "MultiSearch" => {
                        if let Some(fields) = val.get("fields").and_then(Value::as_array) {
                            for f in fields {
                                if let Some(col_name) = f.as_str() {
                                    self.check_single_query_column(table, col_name, props, held)?;
                                }
                            }
                        }
                        continue;
                    }
                    "FilterGroups" => {
                        if let Some(groups) = val.get("groups").and_then(Value::as_array) {
                            for g in groups {
                                if let Some(gmap) = g.as_object() {
                                    self.check_query_columns_permission(table, gmap, props, held)?;
                                }
                            }
                        }
                        continue;
                    }
                    "OwnedBy" => {
                        self.check_owned_by_filter(table, val, props, held)?;
                        continue;
                    }
                    "LinkedTo" => {
                        if let Some(rels) = val.get("relations").and_then(Value::as_object) {
                            for rel_name in rels.keys() {
                                // A read of the link table, or of the relation's table: every
                                // one the registry or the schema names is a table.
                                if let Some(lt) =
                                    find_link_table_relation(table.table_name, rel_name)
                                        .and_then(|link| find_table(link.link_table))
                                {
                                    self.check_table_permission(
                                        lt,
                                        props,
                                        DatabaseRequestType::Read,
                                        held,
                                    )?;
                                } else if let Some(target) =
                                    find_relation(table, rel_name).and_then(target_table_of)
                                {
                                    self.check_table_permission(
                                        target,
                                        props,
                                        DatabaseRequestType::Read,
                                        held,
                                    )?;
                                } else if find_column(table, rel_name).is_some() {
                                    self.check_single_query_column(table, rel_name, props, held)?;
                                }
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }

            if let Some(rel) = find_relation(table, key) {
                let rel_perms =
                    effective_relation_permissions(table, rel, DatabaseRequestType::Read);
                let rel_wc = column_wildcard_for(table, DatabaseRequestType::Read, &rel_perms);
                if rel_perms.is_empty()
                    || held.find_table_wide_block(&rel_perms).is_some()
                    || !held.is_granted_any(&rel_perms, rel_wc)
                {
                    if let Some(fk) = rel.join_column {
                        self.check_single_query_column(table, fk, props, held)?;
                    } else {
                        return Err(
                            self.deny(props, column_query_refusal(rel.property_name, &rel_perms))
                        );
                    }
                } else if let Some(fk) = rel.join_column {
                    self.check_single_query_column(table, fk, props, held)?;
                }
                if let (Some(target), Some(nested)) = (target_table_of(rel), val.as_object()) {
                    if nested.get("_type").is_none() {
                        self.check_relation_filter_columns(
                            table,
                            rel.property_name,
                            target,
                            nested,
                            props,
                            held,
                        )?;
                    }
                }
                continue;
            }

            if find_column(table, key).is_some() {
                self.check_single_query_column(table, key, props, held)?;
            }
        }
        Ok(())
    }

    /// Node's `QueryPermission.checkOwnedByPermission`: a filter by owners reads the owner tables:
    /// the people's when it names people (by id or as `me`), the teams' when it names teams (by
    /// id or as `myTeams`, even for somebody in no team), and both when it asks whether a record
    /// has owners at all. So it is held to what listing those tables by the same owners would be
    /// held to: the table's read, no block on it, and the read of the two columns it compares, the
    /// record's key and `userId` or `teamId`. The query compiler keeps it under `owners`, and to
    /// kinds with owners.
    fn check_owned_by_filter(
        &self,
        table: &PgTableDescriptor,
        filter: &Value,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let Some(entry) = OwnerTableRegistry::get(table.table_name) else {
            return Ok(());
        };
        let reads_every_owner = matches!(
            filter.get("match").and_then(Value::as_str),
            Some("AnyOwner" | "NoOwner")
        );
        let names = |as_reader: &str, ids: &str| {
            filter.get(as_reader).and_then(Value::as_bool) == Some(true)
                || filter
                    .get(ids)
                    .and_then(Value::as_array)
                    .is_some_and(|ids| !ids.is_empty())
        };
        let mut tables_read = Vec::new();
        if reads_every_owner || names("me", "userIds") {
            tables_read.push((entry.owner_user_table, "userId"));
        }
        if reads_every_owner || names("myTeams", "teamIds") {
            tables_read.push((entry.owner_team_table, "teamId"));
        }
        for (owner_table, owner_column) in tables_read {
            // Every table the registry names is in the schema.
            let Some(owner_table) = find_table(owner_table) else {
                continue;
            };
            self.check_table_permission(owner_table, props, DatabaseRequestType::Read, held)?;
            for column in [entry.fk_column, owner_column] {
                let Some(col) = find_column(owner_table, column) else {
                    continue;
                };
                if !self.can_read_related_column(owner_table, col, held) {
                    let why = self.none_read_reason_sentence(owner_table, held);
                    let perms = Self::related_column_filter_permissions(owner_table, col);
                    return Err(self.deny(
                        props,
                        relation_query_refusal(
                            col.name,
                            owner_table.singular_name,
                            "owners",
                            &perms,
                            why.as_deref(),
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Node's `QueryPermission.checkRelationFilterPermission`: validates filter keys inside a
    /// nested relation predicate (`{ rel: { innerKey: ... } }`) using `RelationReadersUtil`.
    fn check_relation_filter_columns(
        &self,
        _outer: &PgTableDescriptor,
        relation_name: &str,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let retired = sanitize_retired_query(target, nested);
        for (inner_key, inner_val) in &retired.query {
            if let Some(col) = find_column(target, inner_key) {
                if col.secret || col.hashed || col.encrypted || col.shown_once {
                    return Err(self.deny(
                        props,
                        format!(
                            "Cannot query protected column '{}' on {}.",
                            col.name, target.singular_name
                        ),
                    ));
                }
                if is_excluded_for_read_with_props(col.name, props) {
                    continue;
                }
                if is_read_by_every_reader_of_relation(col) {
                    continue;
                }
                if !self.can_read_related_column(target, col, held) {
                    let why = self.none_read_reason_sentence(target, held);
                    let perms = Self::related_column_filter_permissions(target, col);
                    return Err(self.deny(
                        props,
                        relation_query_refusal(
                            col.name,
                            target.singular_name,
                            relation_name,
                            &perms,
                            why.as_deref(),
                        ),
                    ));
                }
            } else if let Some(inner_rel) = find_relation(target, inner_key) {
                if let (Some(inner_target), Some(inner_nested)) =
                    (target_table_of(inner_rel), inner_val.as_object())
                {
                    if inner_nested.get("_type").is_none() {
                        self.check_relation_filter_columns(
                            target,
                            inner_rel.property_name,
                            inner_target,
                            inner_nested,
                            props,
                            held,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Why `held` may read none of `target`'s records (`RelationReadersUtil.getWhyNoneIsRead`
    /// formatted via `ColumnRefusalMessage.getNoneReadSentence`).
    fn none_read_reason_sentence(
        &self,
        target: &PgTableDescriptor,
        held: &HeldPermissions,
    ) -> Option<String> {
        let target_read = target.read_permissions();
        if let Some((blocked, teams)) = held.find_table_wide_block(target_read) {
            let title = permission_display_title(&blocked);
            let team_refs: Vec<&str> = teams.iter().map(String::as_str).collect();
            return Some(format!("{}.", block_refusal_clause(title, &team_refs)));
        }
        if let Some(parent_rule) = parent_access_rule(target) {
            if let Some(parent) = find_table(&parent_rule.parent_table) {
                let parent_read = parent.read_permissions();
                if let Some((blocked, teams)) = held.find_table_wide_block(parent_read) {
                    let title = permission_display_title(&blocked);
                    let team_refs: Vec<&str> = teams.iter().map(String::as_str).collect();
                    return Some(format!("{}.", block_refusal_clause(title, &team_refs)));
                }
                let parent_wc = operational_wildcard_for(parent, DatabaseRequestType::Read);
                if !held.is_granted_any(parent_read, parent_wc)
                    && !is_parent_read_optional(target.table_name)
                {
                    let name = if target.singular_name.is_empty() {
                        target.table_name
                    } else {
                        target.singular_name
                    };
                    let article = if name.chars().next().is_some_and(|c| {
                        matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u')
                    }) {
                        "An"
                    } else {
                        "A"
                    };
                    let titles: Vec<&str> = parent_read
                        .iter()
                        .filter_map(|perm| permission_title(perm))
                        .collect();
                    return Some(format!(
                        "{article} {name} is read through its {}, and you need one of these permissions to read {}: {}.",
                        parent.singular_name,
                        parent.plural_name,
                        titles.join(", ")
                    ));
                }
            }
        }
        None
    }

    /// Permissions counted when reading or filtering a column of `target` through a relation
    /// (`RelationReadersUtil.canReadRelatedColumn` / `PendingInviteeProfiles`).
    fn related_column_filter_permissions(
        target: &PgTableDescriptor,
        col: &PgColumnDescriptor,
    ) -> Vec<&'static str> {
        let mut perms = effective_column_permissions(target, col, DatabaseRequestType::Read);
        if perms.is_empty() && !col.has_declared_access_control() {
            perms = target.read_permissions().to_vec();
        }
        if current_user_column(target.table_name).is_some() {
            perms.retain(|&p| p != "CurrentUser");
        }
        perms
    }

    /// Node's `RelationReadersUtil.canReadRelatedColumn`: whether `held` may read `col` of
    /// `target` through a relation by its own read list.
    fn can_read_related_column(
        &self,
        target: &PgTableDescriptor,
        col: &PgColumnDescriptor,
        held: &HeldPermissions,
    ) -> bool {
        if self.none_read_reason_sentence(target, held).is_some() {
            return false;
        }
        let mut table_perms: Vec<&'static str> = target.read_permissions().to_vec();
        let mut col_perms = effective_column_permissions(target, col, DatabaseRequestType::Read);
        if col_perms.is_empty() && !col.has_declared_access_control() {
            col_perms = table_perms.clone();
        }
        if current_user_column(target.table_name).is_some() {
            table_perms.retain(|&p| p != "CurrentUser");
            col_perms.retain(|&p| p != "CurrentUser");
        }
        if col_perms.is_empty() {
            return false;
        }
        let wc =
            if table_perms.is_empty() || !table_perms.iter().all(|perm| col_perms.contains(perm)) {
                None
            } else {
                operational_wildcard_for(target, DatabaseRequestType::Read)
            };
        held.find_table_wide_block(&col_perms).is_none() && held.is_granted_any(&col_perms, wc)
    }

    fn check_single_query_column(
        &self,
        table: &PgTableDescriptor,
        col_name: &str,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let Some(col) = find_column(table, col_name) else {
            return Ok(());
        };
        if col.secret || col.hashed || col.encrypted || col.shown_once {
            return Err(self.deny(
                props,
                format!(
                    "Cannot query protected column '{}' on {}.",
                    col.name, table.singular_name
                ),
            ));
        }
        if is_excluded_for_read_with_props(col.name, props) {
            return Ok(());
        }
        let col_perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
        let col_wc = column_wildcard_for(table, DatabaseRequestType::Read, &col_perms);
        if col_perms.is_empty()
            || held.find_table_wide_block(&col_perms).is_some()
            || !held.is_granted_any(&col_perms, col_wc)
        {
            return Err(self.deny(props, column_query_refusal(col.name, &col_perms)));
        }
        Ok(())
    }

    /// Checks `SelectPermission` (merged column lists + Node's relation-read rules via
    /// `can_read_on_relation_query` / `relation_readers`, #13919, #14173) and computes per-record
    /// column withholding rules (`columns_kept_to_labels`, `columns_kept_to_owners`,
    /// `owner_only_columns`).
    pub fn check_select_permission(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<ColumnWithholdingPlan, DbError> {
        let mut plan = ColumnWithholdingPlan {
            caller_user_id: props.user_id.clone(),
            ..ColumnWithholdingPlan::default()
        };
        let reach = ColumnReach::of(table, held);

        for (key, val) in select {
            if val == &Value::Bool(false) || val.is_null() || is_retired_column(table, key) {
                continue;
            }
            if let Some(rel) = find_relation(table, key) {
                let rel_perms =
                    effective_relation_permissions(table, rel, DatabaseRequestType::Read);
                let rel_wc = column_wildcard_for(table, DatabaseRequestType::Read, &rel_perms);
                if rel_perms.is_empty()
                    || held.find_table_wide_block(&rel_perms).is_some()
                    || !held.is_granted_any(&rel_perms, rel_wc)
                {
                    return Err(
                        self.deny(props, column_select_refusal(rel.property_name, &rel_perms))
                    );
                }
                if let (Some(target), Some(nested)) = (target_table_of(rel), val.as_object()) {
                    self.check_relation_select_columns(
                        table,
                        rel.property_name,
                        target,
                        nested,
                        props,
                        held,
                    )?;
                }
                continue;
            }
            let Some(col) = find_column(table, key) else {
                continue;
            };
            if is_excluded_for_read_with_props(col.name, props) {
                continue;
            }
            let col_perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
            let col_wc = column_wildcard_for(table, DatabaseRequestType::Read, &col_perms);
            if col_perms.is_empty()
                || held.find_table_wide_block(&col_perms).is_some()
                || !held.is_granted_any(&col_perms, col_wc)
            {
                return Err(self.deny(props, column_select_refusal(col.name, &col_perms)));
            }

            // Per-record column withholding when column access is narrower than project-wide
            let blocked_labels = held.matching_labelled_block_ids(&col_perms, col_wc);
            if !blocked_labels.is_empty() {
                plan.columns_blocked_on_labels
                    .insert(col.name.to_string(), blocked_labels);
            }

            let matching = held.matching_allow_rows(&col_perms, col_wc);
            let col_global_wide = col_perms.iter().any(|&p| {
                matches!(p, "Public" | "CurrentUser") && held.allowed_project_wide.contains(p)
            });
            let col_project_wide = col_global_wide || matching.iter().any(|r| r.is_project_wide());

            if !col_project_wide
                && !matching.is_empty()
                && !reach.reads_wherever_the_record_is(&col_perms, &matching)
            {
                let mut label_ids = BTreeSet::new();
                let mut owner_team_ids = BTreeSet::new();
                let mut has_owned = false;

                for row in &matching {
                    if row.is_limited_to_labels() {
                        for lid in &row.label_ids {
                            if let Ok(uuid) = Uuid::parse_str(lid.trim()) {
                                label_ids.insert(uuid);
                            }
                        }
                    } else {
                        // An allow row reaching less than the project that is not limited to
                        // labels is scoped to Owned (`UserPermission::is_project_wide`).
                        has_owned = true;
                        if let Some(tid) = row.team_id.as_deref() {
                            if let Ok(uuid) = Uuid::parse_str(tid.trim()) {
                                owner_team_ids.insert(uuid);
                            }
                        }
                    }
                }
                if !label_ids.is_empty() {
                    plan.columns_kept_to_labels
                        .insert(col.name.to_string(), label_ids.into_iter().collect());
                }
                if has_owned {
                    let uid = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s.trim()).ok());
                    plan.columns_kept_to_owners.insert(
                        col.name.to_string(),
                        (uid, owner_team_ids.into_iter().collect()),
                    );
                }
            }

            if is_owner_only_column(table.table_name, col.name) {
                plan.owner_only_columns.push(col.name.to_string());
            }
        }

        Ok(plan)
    }

    /// Node's `QueryPermission.checkRelationQueryPermission` (#13919):
    /// - Skips excluded read columns (`_id`, timestamps, version unless SSO sign-in awaited).
    /// - Refuses columns without `can_read_on_relation_query` with `400 BadData`.
    /// - Allows every reader of the relation to read `can_read_on_relation_query` columns whose
    ///   `relation_readers` is not `"column-readers"`, without checking target table permissions.
    /// - Enforces the column's own read permissions on `relation_readers == Some("column-readers")`.
    fn check_relation_select_columns(
        &self,
        outer: &PgTableDescriptor,
        relation_name: &str,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        for (inner_key, inner_val) in nested {
            if inner_val == &Value::Bool(false)
                || inner_val.is_null()
                || is_retired_column(target, inner_key)
            {
                continue;
            }
            if let Some(inner_rel) = find_relation(target, inner_key) {
                let rel_perms =
                    effective_relation_permissions(target, inner_rel, DatabaseRequestType::Read);
                let rel_wc = column_wildcard_for(target, DatabaseRequestType::Read, &rel_perms);
                if rel_perms.is_empty()
                    || held.find_table_wide_block(&rel_perms).is_some()
                    || !held.is_granted_any(&rel_perms, rel_wc)
                {
                    return Err(self.deny(
                        props,
                        column_select_refusal(inner_rel.property_name, &rel_perms),
                    ));
                }
                if let (Some(inner_target), Some(deeper)) =
                    (target_table_of(inner_rel), inner_val.as_object())
                {
                    self.check_relation_select_columns(
                        target,
                        inner_rel.property_name,
                        inner_target,
                        deeper,
                        props,
                        held,
                    )?;
                }
                continue;
            }
            let Some(col) = find_column(target, inner_key) else {
                continue;
            };
            if is_excluded_for_read_with_props(col.name, props) {
                continue;
            }
            if !col.can_read_on_relation_query {
                return Err(DbError::BadData(format!(
                    "Column {} on {} does not support read on relation query.",
                    col.name, target.singular_name
                )));
            }
            if is_read_by_every_reader_of_relation(col) {
                continue;
            }
            if is_held_to_its_own_read(col) && !self.can_read_related_column(target, col, held) {
                let why = self.none_read_reason_sentence(target, held);
                let perms = Self::related_column_filter_permissions(target, col);
                return Err(self.deny(
                    props,
                    relation_select_refusal(
                        col.name,
                        target.singular_name,
                        relation_name,
                        outer.singular_name,
                        &perms,
                        why.as_deref(),
                    ),
                ));
            }
        }
        Ok(())
    }

    fn compute_default_owner_only_withholding(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
    ) -> ColumnWithholdingPlan {
        let mut plan = ColumnWithholdingPlan {
            caller_user_id: props.user_id.clone(),
            ..ColumnWithholdingPlan::default()
        };
        for col in table.columns() {
            if is_owner_only_column(table.table_name, col.name) {
                plan.owner_only_columns.push(col.name.to_string());
            }
        }
        plan
    }

    /// Strips any columns/relations from `select` that `props` is not allowed to read
    /// (`readableColumnsOnly = true` on `BaseAPI`), using Node's merged column lists and
    /// relation-read rules (#13919).
    pub fn without_unreadable_columns(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Map<String, Value> {
        if props.is_root || props.is_master_admin {
            return select.clone();
        }
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        let mut filtered = Map::new();

        for (key, val) in select {
            if is_excluded_for_read_with_props(key, props) || is_retired_column(table, key) {
                filtered.insert(key.clone(), val.clone());
                continue;
            }
            if let Some(rel) = find_relation(table, key) {
                let rel_perms =
                    effective_relation_permissions(table, rel, DatabaseRequestType::Read);
                let rel_wc = column_wildcard_for(table, DatabaseRequestType::Read, &rel_perms);
                if !rel_perms.is_empty()
                    && held.find_table_wide_block(&rel_perms).is_none()
                    && held.is_granted_any(&rel_perms, rel_wc)
                {
                    if let (Some(target), Some(nested)) = (target_table_of(rel), val.as_object()) {
                        let clean_nested =
                            self.without_unreadable_related_columns(target, nested, props, &held);
                        filtered.insert(key.clone(), Value::Object(clean_nested));
                    } else {
                        filtered.insert(key.clone(), val.clone());
                    }
                }
                continue;
            }
            if let Some(col) = find_column(table, key) {
                let perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
                let col_wc = column_wildcard_for(table, DatabaseRequestType::Read, &perms);
                if !perms.is_empty()
                    && held.find_table_wide_block(&perms).is_none()
                    && held.is_granted_any(&perms, col_wc)
                {
                    filtered.insert(key.clone(), val.clone());
                }
            }
        }

        filtered
    }

    /// Strips nested relation select fields that cannot be read through a relation (#13919).
    fn without_unreadable_related_columns(
        &self,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Map<String, Value> {
        let mut filtered = Map::new();
        for (key, val) in nested {
            if is_excluded_for_read_with_props(key, props) || is_retired_column(target, key) {
                filtered.insert(key.clone(), val.clone());
                continue;
            }
            if let Some(rel) = find_relation(target, key) {
                let rel_perms =
                    effective_relation_permissions(target, rel, DatabaseRequestType::Read);
                let rel_wc = column_wildcard_for(target, DatabaseRequestType::Read, &rel_perms);
                if !rel_perms.is_empty()
                    && held.find_table_wide_block(&rel_perms).is_none()
                    && held.is_granted_any(&rel_perms, rel_wc)
                {
                    if let (Some(inner_target), Some(deeper)) =
                        (target_table_of(rel), val.as_object())
                    {
                        let clean = self.without_unreadable_related_columns(
                            inner_target,
                            deeper,
                            props,
                            held,
                        );
                        filtered.insert(key.clone(), Value::Object(clean));
                    } else {
                        filtered.insert(key.clone(), val.clone());
                    }
                }
                continue;
            }
            if let Some(col) = find_column(target, key) {
                if !col.can_read_on_relation_query {
                    continue;
                }
                if is_read_by_every_reader_of_relation(col)
                    || (is_held_to_its_own_read(col)
                        && self.can_read_related_column(target, col, held))
                {
                    filtered.insert(key.clone(), val.clone());
                }
            }
        }
        filtered
    }

    /// Validates `sort` columns against caller's read permissions (`SortValidator`, #13919, #14173).
    pub fn check_sort_permission(
        &self,
        table: &PgTableDescriptor,
        sort: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        crate::record_privacy::check_relation_sort(table, sort, props)?;
        for (key, order) in sort {
            if is_retired_column(table, key) {
                continue;
            }
            // A relation every read may name (who created the record) still holds the columns of
            // its record to their own read, as Node's check walks into it.
            if find_column(table, key).is_none() {
                if let Some(rel) = find_relation(table, key) {
                    if let (Some(target), Some(fields), "many-to-one") =
                        (target_table_of(rel), order.as_object(), rel.relation_type)
                    {
                        self.check_relation_sort_columns(target, key, fields, props, held)?;
                    }
                }
                continue;
            }
            if is_excluded_for_read_with_props(key, props) {
                continue;
            }
            if let Some(col) = find_column(table, key) {
                if col.secret || col.hashed || col.encrypted || col.shown_once {
                    return Err(self.deny(
                        props,
                        format!(
                            "Cannot sort by protected column '{}' on {}.",
                            col.name, table.singular_name
                        ),
                    ));
                }
                let perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
                let col_wc = column_wildcard_for(table, DatabaseRequestType::Read, &perms);
                if perms.is_empty()
                    || held.find_table_wide_block(&perms).is_some()
                    || !held.is_granted_any(&perms, col_wc)
                {
                    return Err(self.deny(props, column_sort_refusal(col.name, &perms)));
                }
            }
        }
        Ok(())
    }

    /// Node's `SortValidator.checkRelationSortPermission`: each column of a related record a sort
    /// orders by, held to the read a filter through the relation is held to (a label every reader
    /// of the relation reads, or one the caller may read on the related record), and a relation of
    /// the related record's, a level deeper, the same way. Through more than one relation, a column
    /// the caller reads on some of the related records only is refused: nothing can hold that order
    /// to them (#10472).
    fn check_relation_sort_columns(
        &self,
        target: &PgTableDescriptor,
        relation_path: &str,
        fields: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        for (field, order) in fields {
            if is_retired_column(target, field) {
                continue;
            }
            if let Some(rel) = find_relation(target, field) {
                if let (Some(inner), Some(deeper), "many-to-one") =
                    (target_table_of(rel), order.as_object(), rel.relation_type)
                {
                    let path = format!("{relation_path}.{field}");
                    self.check_relation_sort_columns(inner, &path, deeper, props, held)?;
                }
                continue;
            }
            let Some(col) = find_column(target, field) else {
                continue;
            };
            if col.secret || col.hashed || col.encrypted || col.shown_once {
                return Err(self.deny(
                    props,
                    format!(
                        "Cannot sort by protected column '{}' on {}.",
                        col.name, target.singular_name
                    ),
                ));
            }
            if is_excluded_for_read_with_props(col.name, props)
                || is_read_by_every_reader_of_relation(col)
            {
                continue;
            }
            if !self.can_read_related_column(target, col, held) {
                let why = self.none_read_reason_sentence(target, held);
                let perms = Self::related_column_filter_permissions(target, col);
                return Err(self.deny(
                    props,
                    relation_sort_refusal(
                        col.name,
                        target.singular_name,
                        relation_path,
                        &perms,
                        why.as_deref(),
                    ),
                ));
            }
            if relation_path.contains('.') && !related_reach(target, col, props).is_empty() {
                return Err(self.deny(
                    props,
                    deep_relation_sort_outside_reach_refusal(
                        col.name,
                        target.singular_name,
                        target.plural_name,
                        relation_path,
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Evaluates `CreatePermission`:
    /// - Enforces `EditionPermissions` even for master admins
    /// - Strips `ColumnsOnlyOneUptimeWrites` & retired columns into `fields_left_out`
    /// - Pins tenant column and checks column-level `create_permissions()` + `@OwnerOnlyColumn`:
    ///   a column whose list is empty is the server's to set, and refused to everybody
    /// - Keeps a row somebody adds for themselves to projects they are a member of
    pub fn check_create_permission(
        &self,
        table: &PgTableDescriptor,
        raw_data: &Map<String, Value>,
        props: &InteractionProps,
        initial_fields_left_out: Vec<String>,
    ) -> Result<RbacCreateResult, DbError> {
        self.check_edition_permissions(table, props, DatabaseRequestType::Create, Some(raw_data))?;

        let mut fields_left_out = initial_fields_left_out;
        let mut data = Map::new();

        if props.is_root {
            data = raw_data.clone();
            // Node's stampTenantOnCreate: a create made in a project lands in that project,
            // whatever the payload said. A project, whose tenant column is its own id, is a new
            // tenant: the request's project is not its id.
            let tenant_column = table.tenant_column.filter(|&tc| tc != "_id");
            if let (Some(tc), Some(tid)) = (tenant_column, props.normalized_tenant_id()) {
                data.insert(tc.to_string(), Value::String(tid));
            }
            return Ok(RbacCreateResult {
                data,
                fields_left_out,
            });
        }

        // Multi-tenant creates have no single target project on tenant-scoped tables.
        // Creating a `Project` (`tenant_column == Some("_id")`, its own new tenant) or a
        // non-tenant table (`tenant_column == None`) does not belong to an existing project;
        // the Dashboard sends `is-multi-tenant-query: true` on `POST /api/project` so ModelAPI
        // omits any stale `tenantid` header (matching Node's `CreatePermission.checkCreateInMemberProject`).
        if props.is_multi_tenant_request && table.tenant_column.is_some_and(|tc| tc != "_id") {
            return Err(DbError::BadData(
                "Multi-tenant requests cannot create records.".to_string(),
            ));
        }

        if !props.is_master_admin {
            self.check_public_and_credential_rules(table, props, DatabaseRequestType::Create)?;
            self.check_billing_permissions(table, props, DatabaseRequestType::Create, None)?;
        }

        let tenant_id = props.normalized_tenant_id();
        let held = Self::held_permissions_for(props, tenant_id.as_deref());

        if !props.is_master_admin {
            self.check_table_permission(table, props, DatabaseRequestType::Create, &held)?;
            Self::check_create_in_member_project(table, props, &held)?;
        }

        // Strip retired columns & server-owned/computed columns into fields_left_out on Create!
        for (key, val) in raw_data {
            if is_retired_column(table, key) {
                if !fields_left_out.contains(key) {
                    fields_left_out.push(key.clone());
                }
                continue;
            }
            if let Some(col) = find_column(table, key) {
                if !props.is_master_admin && is_server_owned_on_create(col) {
                    if !fields_left_out.contains(key) {
                        fields_left_out.push(key.clone());
                    }
                    continue;
                }
                if !props.is_master_admin {
                    // Check @OwnerOnlyColumn: cannot set another user's owner-only fields
                    if is_owner_only_column(table.table_name, col.name) {
                        self.check_owner_only_write(raw_data, props, table, col.name)?;
                    }
                    // `_id` never gets here: it is server-owned on a create, and left out above.
                    if is_replaced_on_create(table.table_name, col) {
                        continue;
                    }
                    let perms =
                        effective_column_permissions(table, col, DatabaseRequestType::Create);
                    let create_wc = column_wildcard_for(table, DatabaseRequestType::Create, &perms);
                    if let Some((blocked, teams)) = held.find_table_wide_block(&perms) {
                        let team_clause = team_clause(&teams);
                        return Err(self.deny(
                            props,
                            format!(
                                "Permission '{}' to set column '{}' on {} is blocked{team_clause}.",
                                blocked, col.name, table.singular_name
                            ),
                        ));
                    }
                    // A column nobody may set (an empty list) is refused once the hooks have had
                    // their turn, on the record as it will be written, as Node's
                    // `checkCreatePermissionsOnRecord` refuses it: a hook may refuse the create
                    // first, in its own words (`PgService::refuse_server_only_columns_sent`). No
                    // plan is asked of it: Node asks a plan only of a column its caller may set.
                    if perms.is_empty() {
                        data.insert(key.clone(), val.clone());
                        continue;
                    }
                    if !held.is_granted_any(&perms, create_wc) {
                        return Err(DbError::BadData(column_write_refusal(
                            DatabaseRequestType::Create.verb(),
                            col.name,
                            table.singular_name,
                            &perms,
                        )));
                    }
                    self.check_column_billing_permission(
                        table,
                        col,
                        val,
                        props,
                        DatabaseRequestType::Create,
                    )?;
                }
                data.insert(key.clone(), val.clone());
            } else if let Some(rel) = find_relation(table, key) {
                if !props.is_master_admin {
                    Self::check_list_write(table, rel, DatabaseRequestType::Create, &held)?;
                }
                data.insert(key.clone(), val.clone());
            } else {
                return Err(DbError::BadData(format!(
                    "Unknown column '{key}' on {}.",
                    table.singular_name
                )));
            }
        }

        if !props.is_master_admin {
            Self::keep_create_to_current_user(table, props, &held, &mut data)?;
        }

        // Pin tenant column (never trust caller-supplied cross-tenant projectId)
        if let Some(tc) = table.tenant_column {
            if tc != "_id" {
                if let Some(ref tid) = tenant_id {
                    let tid_uuid = validate_uuid(tid)?;
                    if let Some(supplied) = data.get(tc) {
                        if let Ok(req_uuid) = extract_uuid(supplied) {
                            if req_uuid != tid_uuid && !props.is_master_admin {
                                return Err(self.deny(
                                    props,
                                    "Cannot create a record in a different project than the authenticated tenant."
                                        .to_string(),
                                ));
                            }
                        }
                    }
                    data.insert(tc.to_string(), Value::String(tid_uuid.to_string()));
                } else if !props.is_master_admin
                    && !table.allow_user_query_without_tenant
                    && !table.create_permissions().contains(&"Public")
                {
                    return Err(self.deny(
                        props,
                        format!(
                            "A tenant/project ID is required to create {}.",
                            table.singular_name
                        ),
                    ));
                }
            }
        }

        Ok(RbacCreateResult {
            data,
            fields_left_out,
        })
    }

    /// Whether an update may change `lists` entry by entry (`addToList`, `removeFromList`):
    /// each, as if the update sent it whole.
    pub fn check_list_changes<'a>(
        &self,
        table: &PgTableDescriptor,
        lists: impl Iterator<Item = &'a str>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        for rel in lists.filter_map(|list| find_relation(table, list)) {
            Self::check_list_write(table, rel, DatabaseRequestType::Update, &held)?;
        }
        Ok(())
    }

    /// Whether a write may name the list `rel` of `table` (its labels, its monitors): the
    /// list's own permissions, as a column's. A relation to one record is checked by the
    /// column that holds its id, which the write is given before it gets here.
    fn check_list_write(
        table: &PgTableDescriptor,
        rel: &PgRelationDescriptor,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        if rel.relation_type != "many-to-many" {
            return Ok(());
        }
        let perms = effective_relation_permissions(table, rel, op);
        let wildcard = column_wildcard_for(table, op, &perms);
        if held.find_table_wide_block(&perms).is_none() && held.is_granted_any(&perms, wildcard) {
            return Ok(());
        }
        Err(DbError::BadData(column_write_refusal(
            op.verb(),
            rel.property_name,
            table.singular_name,
            &perms,
        )))
    }

    /// Node's `CreatePermission.checkCreateInMemberProject`: a row somebody adds for themselves
    /// goes into a project they are a member of.
    ///
    /// `CurrentUser` is granted to every signed-in person, whatever project their request
    /// names. Where it is all that lets a caller create - a person's own notification methods,
    /// rules, settings and shift reminders - the request must name a project, and the caller
    /// must have been let into it: an accepted invitation, its sign-in rules met. A caller who
    /// holds a role in the table's create list holds it as a member already.
    fn check_create_in_member_project(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let is_of_a_project = table.tenant_column.is_some_and(|column| column != "_id");
        if !is_of_a_project
            || !Self::is_granted_only_as_current_user(table, DatabaseRequestType::Create, held)
        {
            return Ok(());
        }
        if props.user_id.is_none() {
            return Err(DbError::NotAuthorized(format!(
                "A user session is required to create {}.",
                table.singular_name
            )));
        }
        let Some(project) = props.normalized_tenant_id() else {
            return Err(DbError::BadData(PROJECT_REQUIRED_MESSAGE.to_string()));
        };
        let is_member = props
            .tenant_access(&project)
            .is_some_and(|access| !access.is_sso_sign_in_awaited);
        if !is_member {
            return Err(DbError::NotAuthorized(
                NOT_A_PROJECT_MEMBER_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }

    /// Node's `CreatePermission.checkCreateOwnership`: on a model whose rows belong to a user, a
    /// caller let through only as themselves creates rows for themselves and nobody else. The
    /// row's user is the caller when the payload names nobody; naming another user, by the column
    /// or by the relation over it, is refused; the relation is dropped once checked, so the
    /// column alone says whose row it is.
    fn keep_create_to_current_user(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        held: &HeldPermissions,
        data: &mut Map<String, Value>,
    ) -> Result<(), DbError> {
        if current_user_column(table.table_name).is_none()
            || !Self::is_granted_only_as_current_user(table, DatabaseRequestType::Create, held)
        {
            return Ok(());
        }
        let (column, user_id) =
            Self::current_user_scope(table, props, DatabaseRequestType::Create)?;
        let names_another = |id: &Value| !id.is_null() && extract_uuid(id).ok() != Some(user_id);
        let refusal = DbError::NotAuthorized(format!(
            "You do not have permission to create another user's {}.",
            table.singular_name
        ));
        // The relation over the column: "user" over "userId" (none over User's "_id").
        let relation = column.strip_suffix("Id").unwrap_or_default();
        if let Some(Value::Object(related)) = data.get(relation) {
            if related.get("_id").is_some_and(names_another) {
                return Err(refusal);
            }
            data.remove(relation);
        }
        match data.get(column) {
            Some(owner) if names_another(owner) => Err(refusal),
            Some(owner) if !owner.is_null() => Ok(()),
            _ => {
                data.insert(column.to_string(), Value::String(user_id.to_string()));
                Ok(())
            }
        }
    }

    /// Refuses system-only / immutable / unknown columns on an update payload before hooks run
    /// (`ColumnsOnlyOneUptimeWrites.refuseOnUpdate`, #14197). Column-level update permissions are
    /// checked after `on_before_update` via [`Self::check_update_permission`].
    pub fn check_update_system_columns(
        &self,
        table: &PgTableDescriptor,
        raw_data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        for key in raw_data.keys() {
            if is_retired_column(table, key) {
                continue;
            }
            if key == "_id" {
                return Err(DbError::BadData(
                    "Cannot modify primary key '_id' on update.".to_string(),
                ));
            }
            if let Some(col) = find_column(table, key) {
                if is_server_owned_on_update(table, col) {
                    return Err(DbError::BadData(format!(
                        "Column '{}' on {} is managed by OneUptime and cannot be updated directly.",
                        col.name, table.singular_name
                    )));
                }
                if table.tenant_column == Some(col.name) {
                    return Err(DbError::BadData(format!(
                        "Cannot change tenant column '{}' on update.",
                        col.name
                    )));
                }
            } else if find_relation(table, key).is_none() {
                return Err(DbError::BadData(format!(
                    "Unknown update column '{key}' on {}.",
                    table.singular_name
                )));
            }
        }
        Ok(())
    }

    /// Evaluates `UpdatePermission`:
    /// - Enforces `EditionPermissions` even for master admins (with SCIM tighten-only exception)
    /// - Refuses `ColumnsOnlyOneUptimeWrites` & computed columns with `400 BadData` (unlike Create!)
    /// - Checks Read-for-Write, column `update_permissions()`, `@OwnerOnlyColumn`, and record scope
    pub fn check_update_permission(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<RbacUpdateResult, DbError> {
        let query_res = self.check_query_permissions(
            table,
            raw_query,
            None,
            None,
            props,
            DatabaseRequestType::Update,
            Some(raw_data),
        )?;

        if props.is_root || props.is_master_admin {
            return Ok(RbacUpdateResult {
                branches: query_res.branches,
                data: raw_data.clone(),
            });
        }

        let tenant_id = props.normalized_tenant_id();
        let held = Self::held_permissions_for(props, tenant_id.as_deref());
        let mut clean_data = Map::new();

        for (key, val) in raw_data {
            if is_retired_column(table, key) {
                continue;
            }
            if key == "_id" {
                return Err(DbError::BadData(
                    "Cannot modify primary key '_id' on update.".to_string(),
                ));
            }
            if let Some(col) = find_column(table, key) {
                if is_server_owned_on_update(table, col) {
                    return Err(DbError::BadData(format!(
                        "Column '{}' on {} is managed by OneUptime and cannot be updated directly.",
                        col.name, table.singular_name
                    )));
                }
                if is_owner_only_column(table.table_name, col.name) {
                    self.check_owner_only_write(raw_query, props, table, col.name)?;
                }
                // Cross-tenant projectId change forbidden
                if table.tenant_column == Some(col.name) {
                    return Err(DbError::BadData(format!(
                        "Cannot change tenant column '{}' on update.",
                        col.name
                    )));
                }
                let perms = effective_column_permissions(table, col, DatabaseRequestType::Update);
                let update_wc = column_wildcard_for(table, DatabaseRequestType::Update, &perms);
                if let Some((blocked, teams)) = held.find_table_wide_block(&perms) {
                    let team_clause = team_clause(&teams);
                    return Err(self.deny(
                        props,
                        format!(
                            "Permission '{}' to update column '{}' on {} is blocked{team_clause}.",
                            blocked, col.name, table.singular_name
                        ),
                    ));
                }
                if perms.is_empty() || !held.is_granted_any(&perms, update_wc) {
                    return Err(self.deny(
                        props,
                        format!(
                            "You do not have permission to update column '{}' on {}.",
                            col.name, table.singular_name
                        ),
                    ));
                }
                self.check_column_billing_permission(
                    table,
                    col,
                    val,
                    props,
                    DatabaseRequestType::Update,
                )?;
                clean_data.insert(key.clone(), val.clone());
            } else if let Some(rel) = find_relation(table, key) {
                Self::check_list_write(table, rel, DatabaseRequestType::Update, &held)?;
                clean_data.insert(key.clone(), val.clone());
            } else {
                return Err(DbError::BadData(format!(
                    "Unknown update column '{key}' on {}.",
                    table.singular_name
                )));
            }
        }

        Ok(RbacUpdateResult {
            branches: query_res.branches,
            data: clean_data,
        })
    }

    fn check_owner_only_write(
        &self,
        context_map: &Map<String, Value>,
        props: &InteractionProps,
        table: &PgTableDescriptor,
        col_name: &str,
    ) -> Result<(), DbError> {
        let Some(caller_uid) = props.user_id.as_deref() else {
            return Err(self.deny(
                props,
                format!(
                    "Only the owning user can modify '{}' on {}.",
                    col_name, table.singular_name
                ),
            ));
        };
        if let Some(target_uid_val) = context_map.get("userId") {
            if let Ok(target_uuid) = extract_uuid(target_uid_val) {
                if let Ok(caller_uuid) = validate_uuid(caller_uid) {
                    if target_uuid != caller_uuid {
                        return Err(DbError::NotAuthorized(format!(
                            "Column '{}' on {} can only be modified by its owning user.",
                            col_name, table.singular_name
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Returns `true` when an update payload only disables/turns off a resource (allowed below plan after downgrade).
fn is_disable_only_update(update_data: Option<&Map<String, Value>>) -> bool {
    let Some(data) = update_data else {
        return false;
    };
    if data.is_empty() {
        return false;
    }
    data.iter().all(|(k, v)| {
        (matches!(k.as_str(), "isEnabled" | "enable" | "isActive") && v == &Value::Bool(false))
            || (matches!(
                k.as_str(),
                "disableActiveMonitoring" | "isDisabled" | "isArchived"
            ) && v == &Value::Bool(true))
    })
}

/// Returns `true` when `val` matches the column's default ("feature off") value
/// per Node's `PlanGatedColumnDefault.isPlanGatedColumnDefault`.
fn is_plan_gated_column_default(col: &PgColumnDescriptor, val: &Value) -> bool {
    if val.is_null() {
        return true;
    }
    if let Some(def) = col.default_value {
        return match col.column_type {
            Some("Boolean") => match def {
                "true" => val == &Value::Bool(true),
                "false" => val == &Value::Bool(false),
                _ => false,
            },
            Some("Number") => def.parse::<i64>().ok().is_some_and(|n| {
                val.as_i64() == Some(n)
                    || val
                        .as_f64()
                        .is_some_and(|f| f.is_finite() && f.fract() == 0.0 && f as i64 == n)
            }),
            _ => val.as_str() == Some(def),
        };
    }
    match col.column_type {
        Some("Boolean") => val == &Value::Bool(false),
        Some(
            "Text" | "Short Text" | "Long Text" | "Very Long Text" | "HTML" | "CSS" | "JavaScript"
            | "JavaSCript" | "Markdown" | "Description",
        ) => val.as_str() == Some(""),
        Some("EntityArray") => val.as_array().is_some_and(Vec::is_empty),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{
        PermissionScope, PlanType, UserGlobalAccessPermission, UserTenantAccessPermission,
    };
    use crate::query::{OwnerTables, ParamBinder};
    use serde_json::json;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const P2: &str = "22222222-2222-4222-8222-222222222222";
    const U1: &str = "33333333-3333-4333-8333-333333333333";
    const U2: &str = "44444444-4444-4444-8444-444444444444";
    const T1: &str = "55555555-5555-4555-8555-555555555555";
    const T2: &str = "66666666-6666-4666-8666-666666666666";
    const L1: &str = "77777777-7777-4777-8777-777777777777";
    const L2: &str = "88888888-8888-4888-8888-888888888888";

    #[test]
    fn an_install_bills_its_projects_only_when_the_app_says_so() {
        assert!(!RbacEngine::new().is_billing_enabled);
        let hosted = RbacEngine::new().with_billing_enabled(true);
        assert!(hosted.is_billing_enabled);
        assert!(!hosted.with_billing_enabled(false).is_billing_enabled);
    }

    fn user_with_perms(tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user(U1, Some(tenant));
        props.user_team_ids = vec![T1.to_string(), T2.to_string()];
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            tenant.to_string(),
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn key_with_perms(tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_api_key(tenant, T1, Some("Deploy key"));
        props.current_plan = Some(PlanType::Enterprise);
        let access = UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        };
        props
            .user_tenant_access_permission
            .insert(tenant.to_string(), access);
        props
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// TenantPermission: a caller let through only by CurrentUser keeps to the rows the model's
    /// @CurrentUserCanAccessRecordBy column gives them (TableView's is "createdByUserId"), and an
    /// update or a delete keeps to the rows its caller reads only as themselves.
    #[test]
    fn a_caller_here_only_as_themselves_keeps_to_their_own_rows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let view = find_table("TableView").ok_or("TableView")?;
        let rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
        let file = find_table("File").ok_or("File")?;
        let (read, update, delete) = (
            DatabaseRequestType::Read,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        );
        let scoped = |table: &PgTableDescriptor, props: &InteractionProps, op, query: Value| {
            let result =
                rbac.check_query_permissions(table, &object(query), None, None, props, op, None)?;
            Ok::<_, DbError>(
                result
                    .branches
                    .into_iter()
                    .map(|b| b.query)
                    .collect::<Vec<_>>(),
            )
        };
        let own = |column: &str| json!([{"projectId": P1, column: U1}]);

        // A project member may change and delete only the table views they made.
        let member = user_with_perms(P1, vec![UserPermission::allow("ProjectMember")]);
        assert_eq!(
            json!(scoped(view, &member, update, json!({}))?),
            own("createdByUserId")
        );
        assert_eq!(
            json!(scoped(view, &member, delete, json!({}))?),
            own("createdByUserId")
        );
        assert_eq!(
            json!(scoped(
                view,
                &member,
                update,
                json!({"createdByUserId": U1})
            )?),
            own("createdByUserId")
        );
        let another = DbError::NotAuthorized(
            "You do not have permission to access another user's Table View.".to_string(),
        );
        assert_eq!(
            scoped(view, &member, update, json!({"createdByUserId": U2})),
            Err(another.clone())
        );
        let named_loosely = json!({"createdByUserId": {"_type": "Includes", "value": [U1, U2]}});
        assert_eq!(scoped(view, &member, update, named_loosely), Err(another));
        // One who may edit every table view is not kept to their own.
        let editor = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::allow("EditTableView"),
            ],
        );
        assert_eq!(
            json!(scoped(view, &editor, update, json!({}))?),
            json!([{"projectId": P1}])
        );

        // Edits every member's notification rules, reads only their own: writes only their own.
        let fixer = user_with_perms(
            P1,
            vec![UserPermission::allow("EditProjectUserNotificationRule")],
        );
        assert_eq!(
            json!(scoped(rule, &fixer, update, json!({}))?),
            own("userId")
        );
        assert_eq!(
            json!(scoped(rule, &fixer, delete, json!({}))?),
            own("userId")
        );
        assert_eq!(json!(scoped(rule, &fixer, read, json!({}))?), own("userId"));
        let reader = user_with_perms(
            P1,
            vec![
                UserPermission::allow("EditProjectUserNotificationRule"),
                UserPermission::allow("ReadProjectUserNotificationRule"),
            ],
        );
        assert_eq!(
            json!(scoped(rule, &reader, update, json!({}))?),
            json!([{"projectId": P1}])
        );

        // A key holding CurrentUser is no user, and a model with no user column cannot be scoped.
        let key = key_with_perms(
            P1,
            vec![
                UserPermission::allow("CurrentUser"),
                UserPermission::allow("ProjectMember"),
            ],
        );
        let no_user = scoped(view, &key, update, json!({}))
            .err()
            .ok_or("refused")?;
        assert_eq!(
            (no_user.http_status(), no_user.to_string()),
            (
                422,
                "A user session is required to update Table View.".to_string()
            )
        );
        let unscoped = RbacEngine::current_user_scope(file, &member, update)
            .err()
            .ok_or("refused")?;
        assert_eq!(
            unscoped,
            DbError::NotAuthorized("Current user scope is not configured for File.".to_string())
        );
        Ok(())
    }

    /// CreatePermission.checkCreateOwnership: a caller let through only by CurrentUser creates
    /// rows for themselves, by the column or the relation over it; one holding a role in the
    /// model's create list creates them for anyone.
    #[test]
    fn a_caller_here_only_as_themselves_creates_rows_only_for_themselves(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let email = find_table("UserEmail").ok_or("UserEmail")?;
        let profile = find_table("ProjectUserProfile").ok_or("ProjectUserProfile")?;
        let file = find_table("File").ok_or("File")?;
        let create = |table: &PgTableDescriptor, props: &InteractionProps, data: Value| {
            let created = rbac.check_create_permission(table, &object(data), props, Vec::new())?;
            Ok::<_, DbError>(Value::Object(created.data))
        };
        let member = user_with_perms(P1, vec![UserPermission::allow("ProjectMember")]);
        let mine = json!({"userId": U1, "projectId": P1});

        assert_eq!(create(email, &member, json!({}))?, mine);
        assert_eq!(create(email, &member, json!({"userId": null}))?, mine);
        assert_eq!(create(email, &member, json!({"userId": U1}))?, mine);
        assert_eq!(create(email, &member, json!({"user": {"_id": U1}}))?, mine);
        assert_eq!(
            create(email, &member, json!({"user": {"_id": null}, "userId": U1}))?,
            mine
        );
        let another = DbError::NotAuthorized(
            "You do not have permission to create another user's Email for Notifications."
                .to_string(),
        );
        assert_eq!(
            create(email, &member, json!({"userId": U2})),
            Err(another.clone())
        );
        assert_eq!(
            create(email, &member, json!({"user": {"_id": U2}, "userId": U1})),
            Err(another)
        );

        // A member may add another member's profile; a viewer is here only as themselves.
        let theirs = json!({"userId": U2, "projectId": P1});
        assert_eq!(create(profile, &member, json!({"userId": U2}))?, theirs);
        let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
        let refused = create(profile, &viewer, json!({"userId": U2}))
            .err()
            .ok_or("refused")?;
        assert_eq!(
            refused.to_string(),
            "You do not have permission to create another user's Project User Profile."
        );
        let mut admin = InteractionProps::master_admin(Some(U1));
        admin.tenant_id = Some(P1.to_string());
        assert_eq!(
            create(email, &admin, json!({"userId": U2}))?,
            json!({"userId": U2, "projectId": P1})
        );

        // A model whose rows belong to no user is left as it is; a key is no user.
        assert_eq!(create(file, &member, json!({}))?, json!({}));
        let key = key_with_perms(P1, vec![UserPermission::allow("CurrentUser")]);
        let no_user = create(email, &key, json!({})).err().ok_or("refused")?;
        assert_eq!(
            no_user,
            DbError::NotAuthorized(
                "A user session is required to create Email for Notifications.".to_string()
            )
        );
        Ok(())
    }

    /// PermissionUtil.addTenantScopeToQueryAsRoot: OneUptime itself and a master admin read in
    /// the project the request names, whatever project the query names; with none named, the
    /// query is left as it is.
    #[test]
    fn root_and_master_admin_read_in_the_project_the_request_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let read = DatabaseRequestType::Read;
        let query = |props: &InteractionProps, q: Value| {
            let result =
                rbac.check_query_permissions(incident, &object(q), None, None, props, read, None)?;
            Ok::<_, DbError>(json!(result
                .branches
                .into_iter()
                .map(|b| b.query)
                .collect::<Vec<_>>()))
        };
        let mut root = InteractionProps::root();
        root.tenant_id = Some(P1.to_string());
        let mut admin = InteractionProps::master_admin(Some(U1));
        admin.tenant_id = Some(P1.to_string());
        for props in [&root, &admin] {
            assert_eq!(
                query(props, json!({"projectId": P2}))?,
                json!([{"projectId": P1}])
            );
            assert_eq!(query(props, json!({}))?, json!([{"projectId": P1}]));
        }
        assert_eq!(
            query(&InteractionProps::root(), json!({"projectId": P2}))?,
            json!([{"projectId": P2}])
        );
        // A multi-tenant root read names no single project, whereas a multi-tenant master-admin
        // read is scoped strictly to the master admin's member projects (#14496).
        let mut root_mt = InteractionProps::root();
        root_mt.is_multi_tenant_request = true;
        assert_eq!(
            query(&root_mt, json!({"projectId": P2}))?,
            json!([{"projectId": P2}])
        );

        // Master admin without `is_multi_tenant_request` and without `tenant_id` (Admin Dashboard)
        // stays instance-wide.
        let admin_unscoped = InteractionProps::master_admin(Some(U1));
        assert_eq!(
            query(&admin_unscoped, json!({"projectId": P2}))?,
            json!([{"projectId": P2}])
        );

        // Master admin with `is_multi_tenant_request` belonging only to P1:
        // - empty query scopes strictly to P1;
        // - querying P2 (not a member) yields `ScopePredicate::False` (0 rows).
        admin.is_multi_tenant_request = true;
        admin.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![P1.to_string()],
            global_permissions: Vec::new(),
        });
        assert_eq!(query(&admin, json!({}))?, json!([{"projectId": P1}]));
        let blocked = rbac.check_query_permissions(
            incident,
            &object(json!({"projectId": P2})),
            None,
            None,
            &admin,
            read,
            None,
        )?;
        assert_eq!(blocked.branches.len(), 1);
        assert_eq!(
            blocked.branches[0].scope_predicates,
            vec![ScopePredicate::False]
        );
        Ok(())
    }

    /// Multi-tenant reads by a master admin scope strictly to member projects (#14496):
    /// - member of P1 only -> P1 only (never P2);
    /// - member of no projects -> `ScopePredicate::False` (0 rows, never instance-wide);
    /// - member project awaiting SSO -> omitted on `Incident`, kept on `Project`;
    /// - `TeamMember` (`@AllowUserQueryWithoutTenant`) -> pinned to caller's `userId` so
    ///   pending invitations in non-member projects remain visible.
    #[test]
    fn master_admin_multi_tenant_reads_scope_to_member_projects_and_own_invitations(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let project = find_table("Project").ok_or("Project")?;
        let team_member = find_table("TeamMember").ok_or("TeamMember")?;
        let read = DatabaseRequestType::Read;

        // 1. Master admin belonging to no projects -> ScopePredicate::False (0 rows).
        let mut no_projects = InteractionProps::master_admin(Some(U1));
        no_projects.is_multi_tenant_request = true;
        no_projects.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: Vec::new(),
        });
        let empty_res = rbac.check_query_permissions(
            incident,
            &object(json!({})),
            None,
            None,
            &no_projects,
            read,
            None,
        )?;
        assert_eq!(empty_res.branches.len(), 1);
        assert_eq!(
            empty_res.branches[0].scope_predicates,
            vec![ScopePredicate::False]
        );

        // 2. Master admin belonging to P1 & P2, with P2 awaiting SSO.
        let mut sso_admin = InteractionProps::master_admin(Some(U1));
        sso_admin.is_multi_tenant_request = true;
        sso_admin.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![P1.to_string(), P2.to_string()],
            global_permissions: Vec::new(),
        });
        sso_admin.user_tenant_access_permission.insert(
            P2.to_string(),
            UserTenantAccessPermission {
                permissions: Vec::new(),
                is_sso_sign_in_awaited: true,
            },
        );
        let inc_res = rbac.check_query_permissions(
            incident,
            &object(json!({})),
            None,
            None,
            &sso_admin,
            read,
            None,
        )?;
        let inc_queries: Vec<_> = inc_res.branches.iter().map(|b| json!(b.query)).collect();
        assert_eq!(inc_queries, vec![json!({"projectId": P1})]);

        // Project list still includes P2 so the UI can show the SSO sign-in prompt.
        let proj_res = rbac.check_query_permissions(
            project,
            &object(json!({})),
            None,
            None,
            &sso_admin,
            read,
            None,
        )?;
        let proj_queries: Vec<_> = proj_res.branches.iter().map(|b| json!(b.query)).collect();
        assert_eq!(proj_queries, vec![json!({"_id": P1}), json!({"_id": P2})]);

        // 3. Filter intersection keeps only member projects that also match the filter.
        let mut single_member = InteractionProps::master_admin(Some(U1));
        single_member.is_multi_tenant_request = true;
        single_member.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![P1.to_string()],
            global_permissions: Vec::new(),
        });
        let filtered = rbac.check_query_permissions(
            incident,
            &object(json!({"projectId": {"_type": "Includes", "value": [P1, P2]}})),
            None,
            None,
            &single_member,
            read,
            None,
        )?;
        let filtered_queries: Vec<_> = filtered.branches.iter().map(|b| json!(b.query)).collect();
        assert_eq!(filtered_queries, vec![json!({"projectId": P1})]);

        // 4. TeamMember (`allow_user_query_without_tenant`) pins `userId` so pending invitations
        //    in non-member projects remain visible even when the master admin belongs to no project.
        let inv_res = rbac.check_query_permissions(
            team_member,
            &object(json!({"hasAcceptedInvitation": false})),
            None,
            None,
            &no_projects,
            read,
            None,
        )?;
        assert_eq!(inv_res.branches.len(), 1);
        assert!(inv_res.branches[0].scope_predicates.is_empty());
        assert_eq!(
            json!(inv_res.branches[0].query),
            json!({"hasAcceptedInvitation": false, "userId": U1})
        );
        Ok(())
    }

    fn uuid(id: &str) -> Result<Uuid, uuid::Error> {
        Uuid::parse_str(id)
    }

    /// A block limited to labels takes those labels away from the permissions it names, and
    /// from the wildcard standing for them.
    #[test]
    fn labelled_blocks_are_matched_by_permission_or_wildcard(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rows = [
            UserPermission::block("ReadAllProjectResources").with_labels([L1]),
            UserPermission::block("ReadMonitor").with_labels([L2]),
            UserPermission::block("ReadProjectIncident"),
        ];
        let held = HeldPermissions::from_rows(&rows, &[]);
        let wildcard = Some("ReadAllProjectResources");
        assert_eq!(
            held.matching_labelled_block_ids(&["ReadProjectIncident"], wildcard),
            vec![uuid(L1)?]
        );
        assert_eq!(
            held.matching_labelled_block_ids(&["ReadMonitor"], None),
            vec![uuid(L2)?]
        );
        Ok(())
    }

    /// @OwnerOnlyColumn: the column stays on the caller's own row and nowhere else.
    #[test]
    fn owner_only_columns_stay_on_the_callers_own_rows() {
        let plan = ColumnWithholdingPlan {
            owner_only_columns: vec!["email".to_string()],
            caller_user_id: Some(U1.to_uppercase()),
            ..ColumnWithholdingPlan::default()
        };
        let mut mine = object(json!({"userId": U1, "email": "me@example.com"}));
        plan.apply_to_row(&mut mine, &[], &[], &[]);
        assert_eq!(
            Value::Object(mine),
            json!({"userId": U1, "email": "me@example.com"})
        );
        let mut theirs = object(json!({"userId": U2, "email": "them@example.com"}));
        plan.apply_to_row(&mut theirs, &[], &[], &[]);
        assert_eq!(Value::Object(theirs), json!({"userId": U2}));
    }

    /// A read across projects asks each project on its own: one that refuses is left out, and
    /// a column read only on some labels in another is withheld by those labels.
    #[test]
    fn a_read_across_projects_keeps_the_projects_that_let_it_through(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let mut props = InteractionProps::for_user(U1, None::<&str>);
        props.is_multi_tenant_request = true;
        props.current_plan = Some(PlanType::Enterprise);
        let access = |permissions| UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        };
        let labelled = UserPermission::allow("ReadProjectIncident").with_labels([L1]);
        props
            .user_tenant_access_permission
            .insert(P1.to_string(), access(vec![labelled]));
        props
            .user_tenant_access_permission
            .insert(P2.to_string(), access(Vec::new()));
        let select = object(json!({"title": true}));
        let read = DatabaseRequestType::Read;
        let result = rbac.check_query_permissions(
            incident,
            &Map::new(),
            Some(&select),
            None,
            &props,
            read,
            None,
        )?;
        let queries: Vec<_> = result.branches.iter().map(|b| json!(b.query)).collect();
        assert_eq!(queries, vec![json!({"projectId": P1})]);
        assert_eq!(
            result.withholding.columns_kept_to_labels.get("title"),
            Some(&vec![uuid(L1)?])
        );
        // The plan is P1's own, for P1's rows.
        assert_eq!(
            result
                .withholding_of(Some(uuid(P1)?))
                .and_then(|plan| plan.columns_kept_to_labels.get("title")),
            Some(&vec![uuid(L1)?])
        );
        assert_eq!(result.withholding_of(Some(uuid(P2)?)), None);
        Ok(())
    }

    /// Someone in two projects, reading incidents in both.
    fn reader_in_both(p1: Vec<UserPermission>, p2: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user(U1, None::<&str>);
        props.is_multi_tenant_request = true;
        props.current_plan = Some(PlanType::Enterprise);
        for (project, permissions) in [(P1, p1), (P2, p2)] {
            props.user_tenant_access_permission.insert(
                project.to_string(),
                UserTenantAccessPermission {
                    permissions,
                    is_sso_sign_in_awaited: false,
                },
            );
        }
        props
    }

    /// Node's `TenantPermission.getProjectsTheFilterKeeps`: a read across projects asks only the
    /// projects its filter on the tenant column keeps, each pinned to its own; a filter that
    /// cannot be worked out on an id is refused, and one that keeps none of the caller's
    /// projects reads none.
    #[test]
    fn a_read_across_projects_asks_only_the_projects_its_filter_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let reads = || vec![UserPermission::allow("ReadProjectIncident")];
        let props = reader_in_both(reads(), reads());
        let asked = |query: Value| {
            rbac.check_query_permissions(
                incident,
                &object(query),
                None,
                None,
                &props,
                DatabaseRequestType::Read,
                None,
            )
            .map(|result| {
                result
                    .branches
                    .iter()
                    .map(|branch| json!(branch.query))
                    .collect::<Vec<_>>()
            })
        };
        let both = vec![json!({"projectId": P1}), json!({"projectId": P2})];
        let p1 = vec![json!({"projectId": P1})];
        let p2 = vec![json!({"projectId": P2})];
        assert_eq!(asked(json!({}))?, both);
        assert_eq!(asked(json!({"projectId": {"_type": "NotNull"}}))?, both);
        assert_eq!(
            asked(json!({"projectId": {"_type": "Includes", "value": [P1]}}))?,
            p1
        );
        assert_eq!(
            asked(json!({"projectId": {"_type": "IncludesAll", "value": [P2.to_uppercase()]}}))?,
            p2
        );
        assert_eq!(
            asked(json!({"projectId": {"_type": "IncludesNone", "value": [P1]}}))?,
            p2
        );
        assert_eq!(
            asked(json!({"projectId": {"_type": "NotEqualOrNull", "value": P2}}))?,
            p1
        );
        assert_eq!(
            asked(
                json!({"projectId": {"_type": "EqualTo", "value": {"_type": "ObjectID", "value": P2}}})
            )?,
            p2
        );
        assert_eq!(
            asked(json!({"projectId": P1, "title": "Down"}))?,
            vec![json!({"projectId": P1, "title": "Down"})]
        );
        let refused = "A read of incidents across projects can filter the project only by its ID or a list of IDs. Please pass the project ID in the 'tenantid' header to read one project.";
        for query in [
            json!({"projectId": {"_type": "Search", "value": "11"}}),
            json!({"projectId": {"_type": "Includes", "value": [7]}}),
            json!({"projectId": {"_type": "Includes", "value": P1}}),
            json!({"projectId": 7}),
        ] {
            assert_eq!(asked(query), Err(DbError::BadData(refused.to_string())));
        }
        let none_read =
            DbError::NotAuthorized("Does not have permission to read Incident".to_string());
        assert_eq!(asked(json!({"projectId": U1})), Err(none_read.clone()));
        assert_eq!(asked(json!({"projectId": null})), Err(none_read.clone()));
        assert_eq!(
            asked(json!({"projectId": {"_type": "IsNull"}})),
            Err(none_read)
        );
        Ok(())
    }

    /// A read across projects that no project lets through is refused with the last project's
    /// reason, never answered with nothing (Node's `TenantPermission.addTenantScopeToQuery`).
    #[test]
    fn a_read_across_projects_none_lets_through_is_refused_with_why(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let reads_labels = || vec![UserPermission::allow("ReadProjectLabel")];
        let props = reader_in_both(reads_labels(), reads_labels());
        let read = DatabaseRequestType::Read;
        let refused = rbac
            .check_query_permissions(incident, &Map::new(), None, None, &props, read, None)
            .err()
            .ok_or("a read no project lets through was answered")?;
        let in_p2 = user_with_perms(P2, reads_labels());
        let why = rbac
            .check_query_permissions(incident, &Map::new(), None, None, &in_p2, read, None)
            .err()
            .ok_or("a read in P2 was let through")?;
        assert_eq!(refused, DbError::NotAuthorized(why.to_string()));
        Ok(())
    }

    /// Each project of a read across projects holds its rows to its own grants' columns, and a
    /// row whose project cannot be told to every project's at once.
    #[test]
    fn each_project_of_a_read_across_projects_withholds_its_own_columns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let on =
            |label: &str| vec![UserPermission::allow("ReadProjectIncident").with_labels([label])];
        let props = reader_in_both(on(L1), on(L2));
        let select = object(json!({"title": true}));
        let result = rbac.check_query_permissions(
            incident,
            &Map::new(),
            Some(&select),
            None,
            &props,
            DatabaseRequestType::Read,
            None,
        )?;
        let kept = |plan: Option<&ColumnWithholdingPlan>| {
            plan.and_then(|plan| plan.columns_kept_to_labels.get("title").cloned())
        };
        assert_eq!(
            kept(result.withholding_of(Some(uuid(P1)?))),
            Some(vec![uuid(L1)?])
        );
        assert_eq!(
            kept(result.withholding_of(Some(uuid(P2)?))),
            Some(vec![uuid(L2)?])
        );
        assert_eq!(
            kept(result.withholding_of(None)),
            Some(vec![uuid(L1)?, uuid(L2)?])
        );
        Ok(())
    }

    /// Node's `QueryPermission.checkOwnedByPermission`: a filter by owners reads the people's
    /// owner table when it names people, the teams' when it names teams, and both when it asks
    /// whether a record has owners at all.
    #[test]
    fn a_filter_by_owners_reads_the_owner_tables_it_names() -> Result<(), Box<dyn std::error::Error>>
    {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let props = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadIncidentOwnerUser"),
            ],
        );
        let filtered = |owners: Value| {
            rbac.check_query_permissions(
                incident,
                &object(json!({"owners": owners})),
                None,
                None,
                &props,
                DatabaseRequestType::Read,
                None,
            )
            .map(|_| ())
        };
        filtered(json!({"_type": "OwnedBy", "match": "AnyOf", "me": true}))?;
        filtered(json!({"_type": "OwnedBy", "match": "NoneOf", "userIds": [U2]}))?;
        // What a list of the teams' owner rows is refused with.
        let team_owners = find_table("IncidentOwnerTeam").ok_or("IncidentOwnerTeam")?;
        let not_read = rbac
            .check_query_permissions(
                team_owners,
                &Map::new(),
                None,
                None,
                &props,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("the teams' owner rows were read")?;
        for owners in [
            json!({"_type": "OwnedBy", "match": "AnyOf", "myTeams": true}),
            json!({"_type": "OwnedBy", "match": "AnyOf", "me": true, "teamIds": [T1]}),
            json!({"_type": "OwnedBy", "match": "AnyOwner"}),
            json!({"_type": "OwnedBy", "match": "NoOwner"}),
        ] {
            assert_eq!(filtered(owners.clone()), Err(not_read.clone()), "{owners}");
        }
        Ok(())
    }

    /// The tenant column is pinned to the request's project, whatever the query says of it.
    #[test]
    fn a_project_named_loosely_is_pinned_to_the_requests() -> Result<(), Box<dyn std::error::Error>>
    {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let loose = object(json!({"projectId": {"_type": "Includes", "value": [P1, P2]}}));
        let read = DatabaseRequestType::Read;
        let result =
            rbac.check_query_permissions(incident, &loose, None, None, &owner, read, None)?;
        assert_eq!(json!(result.branches[0].query), json!({"projectId": P1}));
        assert!(result.branches[0].scope_predicates.is_empty());
        Ok(())
    }

    /// Grants narrower than the project: labels that are no ids reach nothing, Owned rows
    /// reach what the caller and the rows' own teams own (a team that is no id reaches nothing),
    /// and on a model the Owned scope has nothing of (no owners, Node's `narrowsRecords`) an
    /// Owned row reaches every record, as a row over the whole project does.
    #[test]
    fn narrow_grants_reach_only_what_they_name() -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let cloud = find_table("CloudAccount").ok_or("CloudAccount")?;
        let props = user_with_perms(P1, Vec::new());
        let read = DatabaseRequestType::Read;
        let scope = |table, rows: &[UserPermission]| {
            let held = HeldPermissions::from_rows(rows, &[]);
            rbac.build_record_scope_predicates(table, &props, read, &held)
        };
        let no_ids = UserPermission::allow("ReadProjectIncident").with_labels(["not-a-label"]);
        assert_eq!(scope(incident, &[no_ids])?, vec![ScopePredicate::False]);
        let owned = |team: Option<&str>| {
            let row =
                UserPermission::allow("ReadProjectIncident").with_scope(PermissionScope::Owned);
            match team {
                Some(team) => row.with_team(team, None::<String>),
                None => row,
            }
        };
        let rows = [owned(Some("not-a-team")), owned(None), owned(Some(T1))];
        let expected = ScopePredicate::OwnedByGrant {
            owner_user_table: "IncidentOwnerUser".to_string(),
            owner_team_table: "IncidentOwnerTeam".to_string(),
            fk_column: "incidentId".to_string(),
            user_id: Some(uuid(U1)?),
            grant_team_ids: vec![uuid(T1)?],
        };
        assert_eq!(scope(incident, &rows)?, vec![expected]);
        let owned_cloud =
            UserPermission::allow("ReadCloudResource").with_scope(PermissionScope::Owned);
        assert_eq!(scope(cloud, &[owned_cloud])?, Vec::new());
        Ok(())
    }

    /// A write needs a read (Node's `ReadPermission.getNarrowingOperations`): an update's and a
    /// delete's records are the ones the write's grants and the read's both reach, a condition
    /// the two share asked once. An Owned grant on a model that takes its owners from another
    /// reaches the rows naming the records the caller or the grant's teams own - an owner table
    /// on a change or a delete, its reads being left to its resource's.
    #[test]
    fn a_write_reaches_only_the_records_its_read_reaches_too(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let owners = find_table("IncidentOwnerTeam").ok_or("IncidentOwnerTeam")?;
        let (read, update, delete) = (
            DatabaseRequestType::Read,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        );
        let scope = |table, op, rows: Vec<UserPermission>| -> Result<_, DbError> {
            let props = user_with_perms(P1, rows);
            let checked =
                rbac.check_query_permissions(table, &Map::new(), None, None, &props, op, None)?;
            Ok(checked
                .branches
                .into_iter()
                .flat_map(|branch| branch.scope_predicates)
                .collect::<Vec<_>>())
        };
        let owned = |permission: &str, team: &str| {
            UserPermission::allow(permission)
                .with_scope(PermissionScope::Owned)
                .with_team(team, None::<String>)
        };
        let owned_by = |team: &str| -> Result<ScopePredicate, uuid::Error> {
            Ok(ScopePredicate::OwnedByGrant {
                owner_user_table: "IncidentOwnerUser".to_string(),
                owner_team_table: "IncidentOwnerTeam".to_string(),
                fk_column: "incidentId".to_string(),
                user_id: Some(uuid(U1)?),
                grant_team_ids: vec![uuid(team)?],
            })
        };

        // A change any incident may have, by a caller who reads only those with a label.
        let labelled_read = UserPermission::allow("ReadProjectIncident").with_labels([L1]);
        let rows = vec![UserPermission::allow("EditProjectIncident"), labelled_read];
        let expected = ScopePredicate::HasAnyLabel {
            join_table: "IncidentLabel".to_string(),
            source_fk: "incidentId".to_string(),
            target_fk: "labelId".to_string(),
            label_ids: vec![uuid(L1)?],
        };
        assert_eq!(scope(incident, update, rows)?, vec![expected]);

        // A delete of any, by a caller who reads only what a team of theirs owns.
        let rows = vec![
            UserPermission::allow("DeleteProjectIncident"),
            owned("ReadProjectIncident", T1),
        ];
        assert_eq!(scope(incident, delete, rows)?, vec![owned_by(T1)?]);

        // Both limited to what one team owns: asked once. To what two teams own: each asked.
        let one_team = vec![
            owned("EditProjectIncident", T1),
            owned("ReadProjectIncident", T1),
        ];
        assert_eq!(scope(incident, update, one_team)?, vec![owned_by(T1)?]);
        let two_teams = vec![
            owned("EditProjectIncident", T1),
            owned("ReadProjectIncident", T2),
        ];
        let expected = vec![owned_by(T1)?, owned_by(T2)?];
        assert_eq!(scope(incident, update, two_teams)?, expected);

        // An owner row is changed only on the incidents the caller or the team owns; owner rows
        // are read through the incident, whose read here is the project's.
        let rows = || {
            vec![
                owned("EditIncidentOwnerTeam", T1),
                owned("ReadIncidentOwnerTeam", T1),
                UserPermission::allow("ReadProjectIncident"),
            ]
        };
        let expected = ScopePredicate::InOwnedRecords {
            column: "incidentId".to_string(),
            kinds: vec![OwnerTables {
                user_table: "IncidentOwnerUser".to_string(),
                team_table: "IncidentOwnerTeam".to_string(),
                fk_column: "incidentId".to_string(),
            }],
            user_id: Some(uuid(U1)?),
            grant_team_ids: vec![uuid(T1)?],
            project_id: Some(uuid(P1)?),
            also_ids: Vec::new(),
            or_null: false,
        };
        assert!(scope(owners, update, rows())?.contains(&expected));
        assert!(!scope(owners, read, rows())?.contains(&expected));
        Ok(())
    }

    /// A model without labels read through a parent that carries them: a grant on it limited
    /// to labels reaches the rows whose parent carries one of them (Node's `ReadPermission
    /// .getGrantedLabelsCondition`, by the key naming the parent), within the caller's read of
    /// the parent. Through a parent that carries none, it reaches no row: the labels of the
    /// other records the rows name are not weighed.
    #[test]
    fn a_narrow_grant_on_rows_read_through_a_parent_keeps_to_the_parents_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let note = find_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
        let props = user_with_perms(P1, Vec::new());
        let read = DatabaseRequestType::Read;
        let incidents_labelled = |label: &str| -> Result<ScopePredicate, uuid::Error> {
            Ok(ScopePredicate::ParentReadable {
                child_fk_column: "incidentId".to_string(),
                parent_table: "Incident".to_string(),
                parent_predicates: vec![ScopePredicate::HasAnyLabel {
                    join_table: "IncidentLabel".to_string(),
                    source_fk: "incidentId".to_string(),
                    target_fk: "labelId".to_string(),
                    label_ids: vec![uuid(label)?],
                }],
            })
        };
        // The notes' own grant: the ones of an incident carrying the label, and of none at all.
        let notes_of_labelled = ScopePredicate::Or(vec![
            ScopePredicate::AllColumnsNull(vec!["incidentId".to_string()]),
            ScopePredicate::KeyLinkedToAnyLabel {
                column: "incidentId".to_string(),
                kinds: vec![LabelJoin {
                    join_table: "IncidentLabel".to_string(),
                    source_fk: "incidentId".to_string(),
                    target_fk: "labelId".to_string(),
                }],
                label_ids: vec![uuid(L1)?],
            },
        ]);
        let notes = UserPermission::allow("ReadIncidentInternalNote").with_labels([L1]);
        let every_incident = HeldPermissions::from_rows(
            &[notes.clone(), UserPermission::allow("ReadProjectIncident")],
            &[],
        );
        assert_eq!(
            rbac.build_record_scope_predicates(note, &props, read, &every_incident)?,
            vec![notes_of_labelled.clone()]
        );
        let labelled = UserPermission::allow("ReadProjectIncident").with_labels([L2]);
        let some_incidents = HeldPermissions::from_rows(&[notes, labelled], &[]);
        let scope = rbac.build_record_scope_predicates(note, &props, read, &some_incidents)?;
        assert_eq!(scope, vec![notes_of_labelled, incidents_labelled(L2)?]);

        // The owning teams of a data asset: the asset carries no labels and references no
        // labelled records, so Node's `ReadPermission.getGrantedLabelsCondition` reaches all rows
        // (#14487 Finding 2). Same for lookup/state/severity/template tables like `IncidentState`!
        let owners = find_table("DataAssetOwnerTeam").ok_or("DataAssetOwnerTeam")?;
        let assets = HeldPermissions::from_rows(
            &[
                UserPermission::allow("ReadDataAssetOwnerTeam").with_labels([L1]),
                UserPermission::allow("ReadDataAsset"),
            ],
            &[],
        );
        assert_eq!(
            rbac.build_record_scope_predicates(owners, &props, read, &assets)?,
            vec![]
        );
        for lookup_name in [
            "IncidentState",
            "IncidentSeverity",
            "AlertState",
            "AlertSeverity",
            "MonitorStatus",
            "IncidentNoteTemplate",
        ] {
            let lookup = find_table(lookup_name).ok_or(lookup_name)?;
            let member = HeldPermissions::from_rows(
                &[UserPermission::allow("ProjectMember").with_labels([L1])],
                &[],
            );
            assert_eq!(
                rbac.build_record_scope_predicates(lookup, &props, read, &member)?,
                vec![],
                "label-limited ProjectMember should see all rows of {lookup_name}"
            );
        }
        Ok(())
    }

    /// Every column a filter names is one the caller may read, inside the composite filters too;
    /// what is not a column of the table is left to the compiler, which refuses it.
    #[test]
    fn filters_name_only_columns_the_caller_may_read() -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let cloud = find_table("CloudAccount").ok_or("CloudAccount")?;
        let props = user_with_perms(P1, Vec::new());
        let reader =
            HeldPermissions::from_rows(&[UserPermission::allow("ReadProjectIncident")], &[]);
        let check = |table, held: &HeldPermissions, query: Value| {
            rbac.check_query_columns_permission(table, &object(query), &props, held)
        };
        let typed = |tag: &str, rest: Value| {
            let mut map = object(rest);
            map.insert("_type".to_string(), json!(tag));
            Value::Object(map)
        };
        let fine = [
            json!({"title": typed("MultiSearch", json!({"value": "db"}))}),
            json!({"title": typed("MultiSearch", json!({"fields": [7, "nope", "title"]}))}),
            json!({"filterGroups": typed("FilterGroups", json!({"match": "AllOf"}))}),
            json!({"filterGroups": typed("FilterGroups", json!({"groups": [1, {"title": "db"}]}))}),
            json!({"linkedTo": typed("LinkedTo", json!({}))}),
            json!({"linkedTo": typed("LinkedTo", json!({"relations": {"nowhere": [U1], "title": ["db"]}}))}),
        ];
        for query in fine {
            assert_eq!(check(incident, &reader, query.clone()), Ok(()), "{query}");
        }
        let owners = json!({"owners": typed("OwnedBy", json!({"me": true}))});
        assert_eq!(check(cloud, &HeldPermissions::default(), owners), Ok(()));
        let unread = check(
            incident,
            &HeldPermissions::default(),
            json!({"title": "db"}),
        )
        .err()
        .ok_or("refused")?;
        assert_eq!(
            unread,
            DbError::NotAuthorized(
                "You do not have permissions to query on - title. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident.".to_string()
            )
        );
        let searched = json!({"title": typed("MultiSearch", json!({"fields": ["title"]}))});
        assert!(check(incident, &HeldPermissions::default(), searched).is_err());
        Ok(())
    }

    /// `readableColumnsOnly`: a relation stays when its table may be read, and a column the
    /// caller may not read is left out.
    #[test]
    fn unreadable_columns_are_left_out_of_a_select() -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let select = json!({"title": true, "project": true, "aiInvestigationDecision": true, "nowhere": true});
        let select = object(select);
        let kept = rbac.without_unreadable_columns(incident, &select, &owner);
        assert_eq!(Value::Object(kept), json!({"title": true, "project": true}));
        Ok(())
    }

    /// BasePermission.isHeldToParentRead: an internal note is read through its incident. A
    /// permission on the notes alone reaches none of them, and a block on reading incidents
    /// refuses them as it refuses the incidents.
    #[test]
    fn rows_read_through_a_parent_need_a_read_of_the_parent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let note = find_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
        let check = |perms: Vec<UserPermission>, op| {
            let props = user_with_perms(P1, perms);
            rbac.check_query_permissions(note, &Map::new(), None, None, &props, op, None)
        };
        let (read, update) = (DatabaseRequestType::Read, DatabaseRequestType::Update);
        let notes = UserPermission::allow("ReadIncidentInternalNote");
        let incidents = UserPermission::allow("ReadProjectIncident");
        let need = "It is read through its Incident, and you need one of these permissions to read Incidents: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident";
        let refused = check(vec![notes.clone()], read).err().ok_or("refused")?;
        assert_eq!(
            refused,
            DbError::NotAuthorized(format!(
                "You do not have permissions to read Incident Internal Note. {need}"
            ))
        );
        let edit = UserPermission::allow("EditIncidentInternalNote");
        let refused = check(vec![notes.clone(), edit], update)
            .err()
            .ok_or("refused")?;
        assert_eq!(
            refused,
            DbError::NotAuthorized(format!(
                "You do not have permissions to update Incident Internal Note. {need}"
            ))
        );
        let block = UserPermission::block("ReadProjectIncident").with_team(T1, Some("Ops"));
        let blocked = check(vec![notes.clone(), incidents.clone(), block], read)
            .err()
            .ok_or("refused")?;
        assert_eq!(blocked.to_string(), "You are not authorized to read Incident Internal Note. It is read through its Incident, and Read Incident is in the \"Ops\" team's permission block list.");
        // A read of every incident reaches every note; one kept to labels reaches theirs.
        let both = check(vec![notes.clone(), incidents], read)?;
        assert!(both.branches[0].scope_predicates.is_empty());
        let labelled = UserPermission::allow("ReadProjectIncident").with_labels([L1]);
        let through = check(vec![notes, labelled], read)?;
        let scope = &through.branches[0].scope_predicates;
        assert!(
            matches!(scope.as_slice(), [ScopePredicate::ParentReadable { parent_table, .. }] if parent_table == "Incident"),
            "{scope:?}"
        );
        Ok(())
    }

    /// A filter on a protected column is refused, and hiding it in a plain object under
    /// "filterGroups" (a composite filter only by its type, under that key) builds no SQL:
    /// the column checks do not see into it, so the compiler must not compile it either.
    #[test]
    fn a_protected_column_hidden_under_a_composite_key_reaches_no_sql(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let api_key = find_table("ApiKey").ok_or("ApiKey")?;
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let read = DatabaseRequestType::Read;
        let check = |query: Value| {
            let query = query.as_object().cloned().unwrap_or_default();
            rbac.check_query_permissions(api_key, &query, None, None, &owner, read, None)
        };
        let prefix = json!({"_type": "StartsWith", "value": "a"});
        let direct = check(json!({"apiKey": prefix})).err().ok_or("refused")?;
        assert_eq!(
            direct.to_string(),
            "Cannot query protected column 'apiKey' on API Key."
        );
        let hidden = json!({"filterGroups": {"match": "AnyOf", "groups": [{"apiKey": prefix}]}});
        let scoped = check(hidden)?;
        let mut b = ParamBinder::new();
        let compiled = crate::query::compile_branches_where(
            api_key,
            "t0",
            &scoped.branches,
            &owner,
            false,
            &mut b,
        );
        let refused = "Unknown query column 'filterGroups' on 'ApiKey'.";
        assert_eq!(compiled, Err(DbError::BadData(refused.to_string())));
        Ok(())
    }

    #[test]
    fn anonymous_401_readonly_422_and_edition_master_admin_rules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;

        // 1. Anonymous request -> 401 (never 422!)
        let anon = InteractionProps::public();
        let err = rbac
            .check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &anon,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("expected 401")?;
        assert_eq!(err.http_status(), 401);

        // 2. Read-only credential -> Read allowed, Create/Update/Delete refused 422
        let mut ro = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        ro.is_read_only_credential = true;
        assert!(rbac
            .check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &ro,
                DatabaseRequestType::Read,
                None
            )
            .is_ok());
        for write_op in [DatabaseRequestType::Update, DatabaseRequestType::Delete] {
            let werr = rbac
                .check_query_permissions(incident, &Map::new(), None, None, &ro, write_op, None)
                .err()
                .ok_or("expected 422")?;
            assert_eq!(werr.http_status(), 422);
        }
        assert_eq!(
            rbac.check_create_permission(incident, &Map::new(), &ro, vec![])
                .err()
                .ok_or("expected 422")?
                .http_status(),
            422
        );

        // 3. MasterAdmin bypasses RBAC, STILL enforces EditionPermissions on Create/Update
        let mut ma = InteractionProps::master_admin(Some(U1));
        ma.is_enterprise_edition = false;
        assert_eq!(
            rbac.check_create_permission(scim, &Map::new(), &ma, vec![])
                .err()
                .ok_or("expected 402")?
                .http_status(),
            402
        );
        // SCIM tighten-only bearerToken rotation (>= 32 chars) passes even without Enterprise license!
        let rotate_ok = json!({"bearerToken": "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4"});
        assert!(rbac
            .check_update_permission(scim, &Map::new(), rotate_ok.as_object().ok_or("obj")?, &ma)
            .is_ok());
        // Short token or extra field is still refused 402
        let rotate_bad = json!({"bearerToken": "short"});
        assert_eq!(
            rbac.check_update_permission(
                scim,
                &Map::new(),
                rotate_bad.as_object().ok_or("obj")?,
                &ma
            )
            .err()
            .ok_or("expected 402")?
            .http_status(),
            402
        );
        // Root bypasses EditionPermissions completely
        let mut root = InteractionProps::root();
        root.is_enterprise_edition = false;
        assert!(rbac
            .check_create_permission(scim, &Map::new(), &root, vec![])
            .is_ok());

        Ok(())
    }

    #[test]
    fn table_wide_block_overrides_allow_and_wildcards_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;

        // Table-wide block on ReadProjectIncident overrides ProjectOwner allow, naming permission & team!
        let blocked_props = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::block("ReadProjectIncident").with_team(T1, Some("Contractors")),
            ],
        );
        let err = rbac
            .check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &blocked_props,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("expected block")?;
        assert_eq!(err.http_status(), 422);
        // On a tenant-scoped read, Node's QueryPermission runs before table block check and
        // refuses pinned `projectId` in Node's exact query refusal words (#14173).
        assert_eq!(
            err.to_string(),
            "You do not have permissions to query on - projectId. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident."
        );
        // Direct table-level permission check names the PermissionHelper title and blocking team (#13941).
        let held_blocked = RbacEngine::held_permissions_for(&blocked_props, Some(P1));
        let tbl_err = rbac
            .check_table_permission(
                incident,
                &blocked_props,
                DatabaseRequestType::Read,
                &held_blocked,
            )
            .err()
            .ok_or("expected table block")?;
        assert_eq!(
            tbl_err.to_string(),
            "You are not authorized to read Incident because Read Incident is in the \"Contractors\" team's permission block list."
        );

        // Operational wildcard ReadAllOperationalResources grants read on Incident
        let wc_props = user_with_perms(
            P1,
            vec![UserPermission::allow("ReadAllOperationalResources")],
        );
        assert!(rbac
            .check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &wc_props,
                DatabaseRequestType::Read,
                None
            )
            .is_ok());

        // Block on wildcard disables only wildcard, NOT explicit ReadProjectIncident!
        let wc_blocked_with_explicit = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadAllOperationalResources"),
                UserPermission::block("ReadAllOperationalResources"),
                UserPermission::allow("ReadProjectIncident"),
            ],
        );
        assert!(rbac
            .check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &wc_blocked_with_explicit,
                DatabaseRequestType::Read,
                None
            )
            .is_ok());

        // Read-for-Write: EditProjectIncident without ReadProjectIncident fails 422!
        let edit_only = user_with_perms(P1, vec![UserPermission::allow("EditProjectIncident")]);
        let rfw = rbac
            .check_update_permission(
                incident,
                &Map::new(),
                json!({"title": "x"}).as_object().ok_or("obj")?,
                &edit_only,
            )
            .err()
            .ok_or("expected read-for-write refusal")?;
        assert_eq!(rfw.http_status(), 422);

        Ok(())
    }

    #[test]
    fn label_blocks_label_grants_owned_scope_and_parent_inheritance(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let inc_feed = find_table("IncidentFeed").ok_or("IncidentFeed")?;
        let probe = find_table("Probe").ok_or("Probe")?;

        // Caller is in Team T1 & Team T2, BUT Owned grant is ONLY on Team T1!
        // Plus label grant on L1 AND labelled block on L2.
        let props = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident").with_labels([L1]),
                UserPermission::allow("ReadProjectIncident")
                    .with_scope(PermissionScope::Owned)
                    .with_team(T1, Some("SRE")),
                UserPermission::block("ReadProjectIncident").with_labels([L2]),
            ],
        );

        let res = rbac.check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &props,
            DatabaseRequestType::Read,
            None,
        )?;
        assert_eq!(res.branches.len(), 1);
        let mut binder = ParamBinder::new();
        let mut sqls = Vec::new();
        for p in &res.branches[0].scope_predicates {
            sqls.push(p.compile("t0", &mut binder)?);
        }
        let joined = sqls.join(" AND ");
        assert!(joined.contains("NOT EXISTS (SELECT 1 FROM \"IncidentLabel\""));
        assert!(joined.contains(" OR "));
        assert!(joined.contains("IncidentOwnerTeam"));
        let params = binder.into_params();
        let t1_uuid = validate_uuid(T1)?;
        let t2_uuid = validate_uuid(T2)?;
        // Strictly uses grant-row team T1, NEVER non-granting team T2!
        assert!(params
            .iter()
            .any(|p| matches!(p, crate::query::SqlParam::UuidArray(v) if v.contains(&t1_uuid) && !v.contains(&t2_uuid))));

        // @CanAccessIfCanReadOn: IncidentFeed inherits Incident's label & owned scope!
        let feed_props = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadIncidentFeed"),
                UserPermission::allow("ReadProjectIncident").with_labels([L1]),
                UserPermission::block("ReadProjectIncident").with_labels([L2]),
            ],
        );
        let feed_res = rbac.check_query_permissions(
            inc_feed,
            &Map::new(),
            None,
            None,
            &feed_props,
            DatabaseRequestType::Read,
            None,
        )?;
        let mut fb = ParamBinder::new();
        let fsql = feed_res.branches[0].scope_predicates[0].compile("t0", &mut fb)?;
        assert!(fsql.contains("EXISTS (SELECT 1 FROM \"Incident\""));
        assert!(fsql.contains("IncidentLabel"));

        // owned_scope_leaves_reads: Probe leaves reads open on Owned scope, narrows Update!
        let probe_props = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadProjectProbe")
                    .with_scope(PermissionScope::Owned)
                    .with_team(T1, Some("Infra")),
                UserPermission::allow("EditProjectProbe")
                    .with_scope(PermissionScope::Owned)
                    .with_team(T1, Some("Infra")),
            ],
        );
        let p_read = rbac.check_query_permissions(
            probe,
            &Map::new(),
            None,
            None,
            &probe_props,
            DatabaseRequestType::Read,
            None,
        )?;
        assert!(p_read.branches[0].scope_predicates.is_empty());
        let name_only = json!({"name": "p"});
        let name_only = name_only.as_object().ok_or("obj")?;
        let p_upd = rbac.check_query_permissions(
            probe,
            &Map::new(),
            None,
            None,
            &probe_props,
            DatabaseRequestType::Update,
            Some(name_only),
        )?;
        assert!(!p_upd.branches[0].scope_predicates.is_empty());

        Ok(())
    }

    #[test]
    fn billing_gates_multi_tenant_withholding_create_update_and_sort(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
        let user_sms = find_table("UserSMS").ok_or("UserSMS")?;

        // 1. Billing unpaid 402
        let mut unpaid = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        unpaid.is_subscription_unpaid = true;
        assert_eq!(
            rbac.check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &unpaid,
                DatabaseRequestType::Read,
                None
            )
            .err()
            .ok_or("402")?
            .http_status(),
            402
        );

        // 2. Plan gate 402 + downgrade leftovers disable-only update allowed
        let project_sso = find_table("ProjectSSO").ok_or("ProjectSSO")?;
        let mut free_props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        free_props.current_plan = Some(PlanType::Free);
        assert_eq!(
            rbac.check_create_permission(ai_agent, &Map::new(), &free_props, vec![])
                .err()
                .ok_or("402")?
                .http_status(),
            402
        );
        assert!(rbac
            .check_update_permission(
                project_sso,
                &Map::new(),
                json!({"isEnabled": false}).as_object().ok_or("obj")?,
                &free_props,
            )
            .is_ok());

        // 3. Multi-tenant read fan-out + reject multi-tenant writes (400) + skip SSO-awaited projects
        let mut mt = InteractionProps::for_user(U1, None::<String>);
        mt.is_multi_tenant_request = true;
        mt.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![P1.into(), P2.into()],
            global_permissions: vec!["CurrentUser".into()],
        });
        mt.user_tenant_access_permission.insert(
            P1.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ReadProjectIncident")],
                is_sso_sign_in_awaited: false,
            },
        );
        mt.user_tenant_access_permission.insert(
            P2.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ReadProjectIncident")],
                is_sso_sign_in_awaited: true,
            },
        );
        let mt_res = rbac.check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &mt,
            DatabaseRequestType::Read,
            None,
        )?;
        assert_eq!(mt_res.branches.len(), 1);
        assert_eq!(mt_res.branches[0].query["projectId"], json!(P1));
        assert_eq!(
            rbac.check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &mt,
                DatabaseRequestType::Delete,
                None
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );

        // 4. Cross-tenant query pin prevents reading P2 when authenticated for P1
        let p1_owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let p2_query = json!({"projectId": P2});
        let p2_query = p2_query.as_object().ok_or("obj")?;
        let xtenant = rbac.check_query_permissions(
            incident,
            p2_query,
            None,
            None,
            &p1_owner,
            DatabaseRequestType::Read,
            None,
        )?;
        assert_eq!(
            xtenant.branches[0].scope_predicates,
            vec![ScopePredicate::False]
        );

        // 5. Create strips server-owned & retired columns into fields_left_out; Update refuses them 400!
        let incident_data =
            json!({"title": "DB down", "createdAt": "2026-01-01", "deletedByUserId": U1});
        let incident_data = incident_data.as_object().ok_or("obj")?;
        let create_res =
            rbac.check_create_permission(incident, incident_data, &p1_owner, vec![])?;
        assert!(!create_res.data.contains_key("createdAt"));
        assert!(!create_res.data.contains_key("deletedByUserId"));
        assert_eq!(create_res.data["projectId"], json!(P1));
        assert!(create_res
            .fields_left_out
            .contains(&"createdAt".to_string()));
        assert!(create_res
            .fields_left_out
            .contains(&"deletedByUserId".to_string()));

        assert_eq!(
            rbac.check_update_permission(
                incident,
                &Map::new(),
                json!({"createdAt": "2026-01-01"})
                    .as_object()
                    .ok_or("obj")?,
                &p1_owner
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );

        // 6. Per-record column withholding & @OwnerOnlyColumn
        let mut plan = ColumnWithholdingPlan {
            caller_user_id: Some(U1.to_string()),
            owner_only_columns: vec!["phone".to_string()],
            ..ColumnWithholdingPlan::default()
        };
        plan.columns_kept_to_labels
            .insert("postmortemNote".to_string(), vec![validate_uuid(L1)?]);
        plan.columns_blocked_on_labels
            .insert("rootCause".to_string(), vec![validate_uuid(L2)?]);
        plan.columns_kept_to_owners.insert(
            "remediationNotes".to_string(),
            (Some(validate_uuid(U1)?), vec![validate_uuid(T1)?]),
        );

        let mut row = json!({
            "_id": P1,
            "userId": U2,
            "phone": "+15551234",
            "postmortemNote": "secret note",
            "rootCause": "blocked cause",
            "remediationNotes": "owner only"
        })
        .as_object()
        .cloned()
        .ok_or("obj")?;
        plan.apply_to_row(&mut row, &[validate_uuid(L2)?], &[], &[validate_uuid(T2)?]);
        assert!(!row.contains_key("phone"));
        assert!(!row.contains_key("postmortemNote"));
        assert!(!row.contains_key("rootCause"));
        assert!(!row.contains_key("remediationNotes"));

        // OwnerOnly write targeting another user refused 422
        let sms_owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        assert_eq!(
            rbac.check_create_permission(
                user_sms,
                json!({"userId": U2, "phone": "+1555"})
                    .as_object()
                    .ok_or("obj")?,
                &sms_owner,
                vec![]
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // 7. SortValidator refuses sorting on secret/encrypted column & without_unreadable_columns strips unreadable
        let code_repo = find_table("CodeRepository").ok_or("CodeRepository")?;
        let held = RbacEngine::held_permissions_for(&p1_owner, Some(P1));
        assert!(rbac
            .check_sort_permission(
                code_repo,
                json!({"secretToken": 1}).as_object().ok_or("obj")?,
                &p1_owner,
                &held
            )
            .is_err());

        let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
        let filtered_sel = rbac.without_unreadable_columns(
            code_repo,
            json!({"_id": true, "name": true, "secretToken": true})
                .as_object()
                .ok_or("obj")?,
            &viewer,
        );
        assert!(filtered_sel.contains_key("_id"));
        assert!(filtered_sel.contains_key("name"));
        assert!(!filtered_sel.contains_key("secretToken"));

        Ok(())
    }

    #[test]
    fn exhaustive_rbac_security_matrix() -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let incident = find_table("Incident").ok_or("Incident")?;
        let team = find_table("Team").ok_or("Team")?;
        let user_tbl = find_table("User").ok_or("User")?;
        let code_repo = find_table("CodeRepository").ok_or("CodeRepository")?;
        let user_sms = find_table("UserSMS").ok_or("UserSMS")?;

        // 1. column_permissions helper for all 4 ops
        let title_col = find_column(incident, "title").ok_or("title")?;
        assert!(!RbacEngine::column_permissions(title_col, DatabaseRequestType::Create).is_empty());
        assert!(!RbacEngine::column_permissions(title_col, DatabaseRequestType::Read).is_empty());
        assert!(!RbacEngine::column_permissions(title_col, DatabaseRequestType::Update).is_empty());
        assert!(RbacEngine::column_permissions(title_col, DatabaseRequestType::Delete).is_empty());

        // 2. Root & MasterAdmin auto-pin explicit tenant_id when single-tenant
        let mut root_p1 = InteractionProps::root();
        root_p1.tenant_id = Some(P1.into());
        let r_res = rbac.check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &root_p1,
            DatabaseRequestType::Read,
            None,
        )?;
        assert_eq!(r_res.branches[0].query["projectId"], json!(P1));
        let rc_res = rbac.check_create_permission(incident, &Map::new(), &root_p1, vec![])?;
        assert_eq!(rc_res.data["projectId"], json!(P1));
        assert_eq!(
            rbac.without_unreadable_columns(
                code_repo,
                json!({"secretToken": true}).as_object().ok_or("obj")?,
                &root_p1
            ),
            json!({"secretToken": true})
                .as_object()
                .cloned()
                .ok_or("obj")?
        );

        // 3. CurrentUser self-pin on User table & cross-user refusal (422)
        let u1_props = InteractionProps::for_user(U1, None::<String>);
        let self_res = rbac.check_query_permissions(
            user_tbl,
            &Map::new(),
            None,
            None,
            &u1_props,
            DatabaseRequestType::Read,
            None,
        )?;
        assert_eq!(self_res.branches[0].query["_id"], json!(U1));
        assert_eq!(
            rbac.check_query_permissions(
                user_tbl,
                json!({"_id": U2}).as_object().ok_or("obj")?,
                None,
                None,
                &u1_props,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // Multi-tenant fallback to CurrentUser on user-scoped table without tenants (TeamMember!)
        let team_member_tbl = find_table("TeamMember").ok_or("TeamMember")?;
        let mut mt_user = InteractionProps::for_user(U1, None::<String>);
        mt_user.is_multi_tenant_request = true;
        let mt_self = rbac.check_query_permissions(
            team_member_tbl,
            &Map::new(),
            None,
            None,
            &mt_user,
            DatabaseRequestType::Read,
            None,
        )?;
        assert_eq!(mt_self.branches[0].query["userId"], json!(U1));
        // Multi-tenant refused on table with is_multi_tenant_query_allowed == false (e.g. CodeRepository)
        assert!(!code_repo.is_multi_tenant_query_allowed);
        assert_eq!(
            rbac.check_query_permissions(
                code_repo,
                &Map::new(),
                None,
                None,
                &mt_user,
                DatabaseRequestType::Read,
                None
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );

        // Tenantless user cannot query tenant-required table Incident -> 422
        assert_eq!(
            rbac.check_query_permissions(
                incident,
                &Map::new(),
                None,
                None,
                &u1_props,
                DatabaseRequestType::Read,
                None
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // 4. QueryPermission checks across MultiSearch, FilterGroups, OwnedBy, LinkedTo, nested M2O,
        // secret column query refusal, blocked column query refusal, and unreadable column refusal
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        assert!(rbac
            .check_query_permissions(
                incident,
                json!({
                    "_ms": {"_type": "MultiSearch", "value": "x", "fields": ["title"]},
                    "filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"title": "a"}]},
                    "owners": {"_type": "OwnedBy", "match": "AnyOwner"},
                    "linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"labels": [L1], "projectId": [P1]}},
                    "project": {"name": "Prod"}
                })
                .as_object()
                .ok_or("obj")?,
                None,
                None,
                &owner,
                DatabaseRequestType::Read,
                None,
            )
            .is_ok());

        // LinkedTo on Team.members checks TeamMember read permission!
        assert!(rbac
            .check_query_permissions(
                team,
                json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"members": [U1]}}})
                    .as_object()
                    .ok_or("obj")?,
                None,
                None,
                &owner,
                DatabaseRequestType::Read,
                None,
            )
            .is_ok());

        // Secret/encrypted column query refused even for ProjectOwner!
        assert_eq!(
            rbac.check_query_permissions(
                code_repo,
                json!({"secretToken": "x"}).as_object().ok_or("obj")?,
                None,
                None,
                &owner,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // Viewer cannot query or select secretToken on CodeRepository
        let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
        assert_eq!(
            rbac.check_query_permissions(
                code_repo,
                &Map::new(),
                json!({"secretToken": true}).as_object(),
                None,
                &viewer,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // Table-wide block on column permission blocks Query, Select, and Sort!
        let col_blocked = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::block("ReadProjectIncident").with_team(T1, Some("SecOps")),
            ],
        );
        let held_blk = RbacEngine::held_permissions_for(&col_blocked, Some(P1));
        assert!(rbac
            .check_query_columns_permission(
                incident,
                json!({"title": "x"}).as_object().ok_or("obj")?,
                &col_blocked,
                &held_blk
            )
            .is_err());
        assert!(rbac
            .check_select_permission(
                incident,
                json!({"title": true}).as_object().ok_or("obj")?,
                &col_blocked,
                &held_blk
            )
            .is_err());
        assert!(rbac
            .check_sort_permission(
                incident,
                json!({"title": 1}).as_object().ok_or("obj")?,
                &col_blocked,
                &held_blk
            )
            .is_err());

        // Read-for-Write with blocked Read permission
        let rfw_blocked = user_with_perms(
            P1,
            vec![
                UserPermission::allow("EditProjectIncident"),
                UserPermission::block("ReadProjectIncident").with_team(T1, Some("Audit")),
            ],
        );
        assert_eq!(
            rbac.check_update_permission(
                incident,
                &Map::new(),
                json!({"title": "x"}).as_object().ok_or("obj")?,
                &rfw_blocked
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // 5. SelectPermission with nested relation + per-record column withholding calculation
        let scoped_col_reader = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([L1]),
                UserPermission::allow("ReadProjectIncident")
                    .with_scope(PermissionScope::Owned)
                    .with_team(T1, Some("SRE")),
                UserPermission::block("ReadProjectIncident").with_labels([L2]),
                UserPermission::allow("ReadProject"),
            ],
        );
        let held_sc = RbacEngine::held_permissions_for(&scoped_col_reader, Some(P1));
        let title_select = json!({"title": true, "project": {"name": true}});
        let title_select = title_select.as_object().ok_or("obj")?;
        let wh =
            rbac.check_select_permission(incident, title_select, &scoped_col_reader, &held_sc)?;
        assert!(wh.columns_kept_to_labels.contains_key("title"));
        assert!(wh.columns_kept_to_owners.contains_key("title"));
        assert!(wh.columns_blocked_on_labels.contains_key("title"));

        // Per-record withholding allows column when EITHER label matches OR owner matches!
        let mut r_owner_ok = json!({"_id": P1, "title": "kept-by-owner"})
            .as_object()
            .cloned()
            .ok_or("obj")?;
        wh.apply_to_row(&mut r_owner_ok, &[], &[validate_uuid(U1)?], &[]);
        assert_eq!(r_owner_ok["title"], json!("kept-by-owner"));

        // without_unreadable_columns keeps relations the caller may read (including `labels`,
        // whose read list accepts ReadProjectIncident) and strips unreadable columns/relations.
        let cleaned_rel = rbac.without_unreadable_columns(
            incident,
            json!({"_id": true, "project": {"name": true}, "labels": true, "aiInvestigationDecision": true})
                .as_object()
                .ok_or("obj")?,
            &scoped_col_reader,
        );
        assert!(cleaned_rel.contains_key("project"));
        assert!(cleaned_rel.contains_key("labels"));
        assert!(!cleaned_rel.contains_key("aiInvestigationDecision"));

        // 6. CreatePermission & UpdatePermission edge rejections
        // Multi-tenant create -> 400
        assert_eq!(
            rbac.check_create_permission(incident, &Map::new(), &mt_user, vec![])
                .err()
                .ok_or("400")?
                .http_status(),
            400
        );
        // Cross-tenant projectId on create -> 422
        assert_eq!(
            rbac.check_create_permission(
                incident,
                json!({"projectId": P2, "title": "cross"})
                    .as_object()
                    .ok_or("obj")?,
                &owner,
                vec![]
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );
        // Unknown column on create & update -> 400
        assert_eq!(
            rbac.check_create_permission(
                incident,
                json!({"bogusColumn": 1}).as_object().ok_or("obj")?,
                &owner,
                vec![]
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );
        assert_eq!(
            rbac.check_update_permission(
                incident,
                &Map::new(),
                json!({"bogusColumn": 1}).as_object().ok_or("obj")?,
                &owner
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );
        // Cannot modify _id or projectId on update -> 400
        assert_eq!(
            rbac.check_update_permission(
                incident,
                &Map::new(),
                json!({"_id": P2}).as_object().ok_or("obj")?,
                &owner
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );
        assert_eq!(
            rbac.check_update_permission(
                incident,
                &Map::new(),
                json!({"projectId": P2}).as_object().ok_or("obj")?,
                &owner
            )
            .err()
            .ok_or("400")?
            .http_status(),
            400
        );
        // Create column blocked & update column blocked -> 422
        let create_blk = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::block("CreateProjectIncident").with_team(T1, Some("Freeze")),
            ],
        );
        assert_eq!(
            rbac.check_create_permission(
                incident,
                json!({"title": "x"}).as_object().ok_or("obj")?,
                &create_blk,
                vec![]
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );
        // API key (no user_id) cannot write @OwnerOnlyColumn
        let mut api_owner = InteractionProps::for_api_key(P1, U1, Some("Key"));
        api_owner.user_tenant_access_permission.insert(
            P1.into(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        assert_eq!(
            rbac.check_create_permission(
                user_sms,
                json!({"phone": "+1555000"}).as_object().ok_or("obj")?,
                &api_owner,
                vec![]
            )
            .err()
            .ok_or("422")?
            .http_status(),
            422
        );

        // is_disable_only_update edge cases
        assert!(!is_disable_only_update(None));
        assert!(!is_disable_only_update(Some(&Map::new())));
        assert!(!is_disable_only_update(
            json!({"isEnabled": true}).as_object()
        ));
        assert!(is_disable_only_update(
            json!({"disableActiveMonitoring": true, "isEnabled": false}).as_object()
        ));

        Ok(())
    }

    /// A model whose parent read is optional (Node's `isParentReadOptional`) is read by its own
    /// rule by a caller who reads no parent, while a block on the parent's read still refuses;
    /// any other model read through a parent refuses such a caller. `is_held_to_parent_read`
    /// says which, as Node's `isHeldToParentRead` does.
    #[test]
    fn a_parent_read_is_optional_only_where_nodes_model_says_so(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let read = DatabaseRequestType::Read;
        let rules = find_table("MetricPipelineRule").ok_or("MetricPipelineRule")?;
        let services = find_table("Service").ok_or("Service")?;
        let reads_rules = UserPermission::allow("ReadProjectMetricPipelineRule");

        // No service read: the rules by their own rule.
        let rule_reader = user_with_perms(P1, vec![reads_rules.clone()]);
        assert!(!rbac.is_held_to_parent_read(rules, services, &rule_reader, read)?);
        let checked =
            rbac.check_query_permissions(rules, &Map::new(), None, None, &rule_reader, read, None)?;
        assert!(checked
            .branches
            .iter()
            .all(|branch| branch.scope_predicates.is_empty()));

        // A service read: held to it. A block on it: refused.
        let both = vec![reads_rules.clone(), UserPermission::allow("ReadService")];
        let service_reader = user_with_perms(P1, both);
        assert!(rbac.is_held_to_parent_read(rules, services, &service_reader, read)?);
        let mut block = UserPermission::allow("ReadService");
        block.is_block_permission = true;
        let blocked = user_with_perms(P1, vec![reads_rules, block]);
        assert!(matches!(
            rbac.is_held_to_parent_read(rules, services, &blocked, read),
            Err(DbError::NotAuthorized(_))
        ));

        // A model whose parent read is not optional: refused without it.
        let scim = find_table("StatusPageSCIM").ok_or("StatusPageSCIM")?;
        let pages = find_table("StatusPage").ok_or("StatusPage")?;
        let scim_reader = user_with_perms(P1, vec![UserPermission::allow("ReadStatusPageSSO")]);
        let refusal = rbac.is_held_to_parent_read(scim, pages, &scim_reader, read);
        assert!(
            matches!(&refusal, Err(DbError::NotAuthorized(message))
                if message.starts_with("You do not have permissions to read ")),
            "{refusal:?}"
        );
        assert!(matches!(
            rbac.check_query_permissions(scim, &Map::new(), None, None, &scim_reader, read, None),
            Err(DbError::NotAuthorized(_))
        ));
        Ok(())
    }

    /// Announcements, read through the status pages they are on: within the caller's read of
    /// status pages - on one they read, on none their block on reading pages takes away - and
    /// refused without one, as Node's `BasePermission` holds them. A grant on announcements
    /// limited to labels reaches those on a page carrying one.
    #[test]
    fn rows_read_through_a_list_of_parents_keep_to_the_parents_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let announcements = find_table("StatusPageAnnouncement").ok_or("StatusPageAnnouncement")?;
        let props = user_with_perms(P1, Vec::new());
        let read = DatabaseRequestType::Read;
        let on = |parent_predicates, on_one, is_live| ScopePredicate::ParentListReadable {
            join_table: "AnnouncementStatusPage".to_string(),
            child_fk: "announcementId".to_string(),
            parent_fk: "statusPageId".to_string(),
            parent_table: "StatusPage".to_string(),
            parent_predicates,
            on_one,
            is_live,
        };
        let carrying = |label: &str| -> Result<Vec<ScopePredicate>, uuid::Error> {
            Ok(vec![ScopePredicate::HasAnyLabel {
                join_table: "StatusPageLabel".to_string(),
                source_fk: "statusPageId".to_string(),
                target_fk: "labelId".to_string(),
                label_ids: vec![uuid(label)?],
            }])
        };
        let reads = || UserPermission::allow("ReadStatusPageAnnouncement");
        let pages = || UserPermission::allow("ReadProjectStatusPage");
        let scope = |rows: Vec<UserPermission>| {
            let held = HeldPermissions::from_rows(&rows, &[]);
            rbac.build_record_scope_predicates(announcements, &props, read, &held)
        };

        assert_eq!(
            scope(vec![reads(), pages().with_labels([L1])])?,
            vec![on(carrying(L1)?, true, true)]
        );
        let blocked = UserPermission::block("ReadProjectStatusPage").with_labels([L2]);
        assert_eq!(
            scope(vec![reads(), pages(), blocked])?,
            vec![on(carrying(L2)?, false, false)]
        );
        assert_eq!(scope(vec![reads(), pages()])?, Vec::new());
        // The announcements' own grant: the ones on a page carrying the label, and on no page.
        assert_eq!(
            scope(vec![reads().with_labels([L1]), pages()])?,
            vec![ScopePredicate::Or(vec![
                ScopePredicate::And(vec![
                    ScopePredicate::AllColumnsNull(Vec::new()),
                    on(Vec::new(), false, false),
                ]),
                on(carrying(L1)?, true, false),
            ])]
        );
        assert!(matches!(
            scope(vec![reads()]),
            Err(DbError::NotAuthorized(_))
        ));
        Ok(())
    }

    #[test]
    fn merged_column_lists_allow_rule_actor_and_working_hours_columns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let held_owner = RbacEngine::held_permissions_for(&owner, Some(P1));

        // 1. RuleBaseModel `criteria` and `emptiedLimits` (#13919)
        for rule_table in ["AIPostmortemRule", "AlertEpisodeLabelRule"] {
            let table = find_table(rule_table).ok_or(rule_table)?;
            let select = object(json!({ "criteria": true, "emptiedLimits": true }));
            rbac.check_select_permission(table, &select, &owner, &held_owner)?;
            rbac.check_query_columns_permission(
                table,
                &object(json!({ "criteria": "x", "emptiedLimits": "y" })),
                &owner,
                &held_owner,
            )?;
            let kept = rbac.without_unreadable_columns(table, &select, &owner);
            assert!(kept.contains_key("criteria"), "{rule_table}.criteria");
            assert!(
                kept.contains_key("emptiedLimits"),
                "{rule_table}.emptiedLimits"
            );
        }

        // 2. Record-actor columns and relation on any model (#13919), never readable by Public
        let incident = find_table("Incident").ok_or("Incident")?;
        let actor_select = object(json!({
            "createdByActorType": true,
            "createdByActorId": true,
            "lastModifiedAt": true,
            "lastModifiedByActorType": true,
            "lastModifiedByActorId": true,
            "lastModifiedByUserId": true,
            "lastModifiedByUser": { "name": true },
        }));
        rbac.check_select_permission(incident, &actor_select, &owner, &held_owner)?;
        let public = InteractionProps::public();
        let held_public = RbacEngine::held_permissions_for(&public, None);
        let status_page = find_table("StatusPage").ok_or("StatusPage")?;
        let pub_actor = rbac.check_select_permission(
            status_page,
            &object(json!({ "createdByActorType": true })),
            &public,
            &held_public,
        );
        assert!(
            pub_actor.is_err(),
            "Public must never read record-actor columns"
        );

        // 3. OnCallRuleBaseModel working-hours columns + relation (#13919)
        let on_call_rule = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
        let wh_select = object(json!({
            "whenToPage": true,
            "workingHours": true,
            "workingHoursTimezone": true,
            "workingHoursHolidayCalendarId": true,
            "workingHoursHolidayCalendar": { "name": true },
            "aiHoldTimeInMinutes": true,
            "pageAs": true,
        }));
        rbac.check_select_permission(on_call_rule, &wh_select, &owner, &held_owner)?;
        let wh_kept = rbac.without_unreadable_columns(on_call_rule, &wh_select, &owner);
        for key in [
            "whenToPage",
            "workingHours",
            "workingHoursTimezone",
            "workingHoursHolidayCalendarId",
            "workingHoursHolidayCalendar",
            "aiHoldTimeInMinutes",
            "pageAs",
        ] {
            assert!(wh_kept.contains_key(key), "missing {key}");
        }
        Ok(())
    }

    #[test]
    fn relation_read_rules_honor_can_read_on_relation_query_and_column_readers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let monitor_probe = find_table("MonitorProbe").ok_or("MonitorProbe")?;

        // Caller can read MonitorProbe (and its `probe` relation) but NOT the `Probe` table.
        let mp_reader = user_with_perms(P1, vec![UserPermission::allow("ReadMonitorProbe")]);
        let held_mp = RbacEngine::held_permissions_for(&mp_reader, Some(P1));

        // `Probe.isGlobalProbe` has canReadOnRelationQuery=true, relationReaders=None, and own
        // read_permissions=[] -> every reader of `probe` may read it through the relation (#13919).
        rbac.check_select_permission(
            monitor_probe,
            &object(json!({ "probe": { "isGlobalProbe": true, "name": true } })),
            &mp_reader,
            &held_mp,
        )?;

        // `Probe.snmpTrapReceiver` has canReadOnRelationQuery=true, relationReaders="column-readers":
        // refused to caller lacking Probe read permissions, allowed to caller with ReadProjectProbe.
        let refused_traps = rbac
            .check_select_permission(
                monitor_probe,
                &object(json!({ "probe": { "snmpTrapReceiver": true } })),
                &mp_reader,
                &held_mp,
            )
            .err()
            .ok_or("expected column-readers refusal")?;
        assert_eq!(
            refused_traps,
            DbError::NotAuthorized(
                "You do not have permissions to read snmpTrapReceiver of Probe through probe on Monitor Probe. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Settings Admin, Settings Member, Settings Viewer, Read Probe.".to_string()
            )
        );

        let both = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ReadMonitorProbe"),
                UserPermission::allow("ReadProjectProbe"),
            ],
        );
        let held_both = RbacEngine::held_permissions_for(&both, Some(P1));
        rbac.check_select_permission(
            monitor_probe,
            &object(json!({ "probe": { "snmpTrapReceiver": true } })),
            &both,
            &held_both,
        )?;

        // `Probe.key` has canReadOnRelationQuery=false -> refused as 400 BadData even to ProjectOwner.
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let held_owner = RbacEngine::held_permissions_for(&owner, Some(P1));
        let refused_key = rbac
            .check_select_permission(
                monitor_probe,
                &object(json!({ "probe": { "key": true } })),
                &owner,
                &held_owner,
            )
            .err()
            .ok_or("expected bad data for non-relation-readable column")?;
        assert_eq!(
            refused_key,
            DbError::BadData(
                "Column key on Probe does not support read on relation query.".to_string()
            )
        );

        // `UserOnCallLog.acknowledgedByUser` relation has empty read permissions -> refused even to owner.
        let on_call_log = find_table("UserOnCallLog").ok_or("UserOnCallLog")?;
        let refused_rel = rbac
            .check_select_permission(
                on_call_log,
                &object(json!({ "acknowledgedByUser": { "name": true } })),
                &owner,
                &held_owner,
            )
            .err()
            .ok_or("expected unreadable relation refusal")?;
        assert_eq!(
            refused_rel,
            DbError::NotAuthorized(
                "You do not have permissions to select on - acknowledgedByUser. No permission allows it: the column is not readable through the API.".to_string()
            )
        );

        // `without_unreadable_columns` honors the exact same relation-read rules.
        let filtered = rbac.without_unreadable_columns(
            monitor_probe,
            &object(json!({
                "probe": {
                    "isGlobalProbe": true,
                    "snmpTrapReceiver": true,
                    "key": true,
                }
            })),
            &mp_reader,
        );
        assert_eq!(
            Value::Object(filtered),
            json!({ "probe": { "isGlobalProbe": true } })
        );
        let filtered_log = rbac.without_unreadable_columns(
            on_call_log,
            &object(json!({ "_id": true, "acknowledgedByUser": { "name": true } })),
            &owner,
        );
        assert_eq!(Value::Object(filtered_log), json!({ "_id": true }));
        Ok(())
    }

    #[test]
    fn billing_unknown_plan_refuses_non_free_gate_when_billing_enabled(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hosted = RbacEngine::new().with_billing_enabled(true);
        let self_hosted = RbacEngine::new().with_billing_enabled(false);
        let sso = find_table("ProjectSSO").ok_or("ProjectSSO")?;
        let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
        let sp_scim = find_table("StatusPageSCIM").ok_or("StatusPageSCIM")?;
        let api_key_perm = find_table("ApiKeyPermission").ok_or("ApiKeyPermission")?;
        let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
        let workflow = find_table("Workflow").ok_or("Workflow")?;
        let cloud_account = find_table("CloudAccount").ok_or("CloudAccount")?;
        let incident = find_table("Incident").ok_or("Incident")?;
        let status_page = find_table("StatusPage").ok_or("StatusPage")?;

        let mut tenant_no_plan = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        tenant_no_plan.current_plan = None;

        let category_choice =
            find_column(status_page, "allowSubscribersToChooseIncidentCategories")
                .ok_or("category choice")?;
        assert!(
            !find_table("StatusPageIncidentCategory")
                .ok_or("incident category")?
                .requires_enterprise
        );
        self_hosted.check_column_billing_permission(
            status_page,
            category_choice,
            &json!(true),
            &tenant_no_plan,
            DatabaseRequestType::Update,
        )?;
        assert!(hosted
            .check_column_billing_permission(
                status_page,
                category_choice,
                &json!(true),
                &tenant_no_plan,
                DatabaseRequestType::Update
            )
            .is_err());

        // Hosted (billing enabled): missing plan on a non-Free plan gate refuses with PLAN_UNKNOWN_MESSAGE (#14072).
        for (table, op) in [
            (sso, DatabaseRequestType::Create),
            (scim, DatabaseRequestType::Create),
            (sp_scim, DatabaseRequestType::Create),
            (api_key_perm, DatabaseRequestType::Delete),
            (sso, DatabaseRequestType::Update),
            (ai_agent, DatabaseRequestType::Create),
            (workflow, DatabaseRequestType::Create),
        ] {
            let err = hosted
                .check_billing_permissions(table, &tenant_no_plan, op, None)
                .err()
                .ok_or("expected PLAN_UNKNOWN_MESSAGE refusal")?;
            assert_eq!(
                err,
                DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string())
            );
        }

        // Downgrade leftovers: disable-only update, readableBelowPlan reads, and non-deleteStaysGated deletes
        // are allowed without knowing the plan (matches Node `PlanGatedTable.ts`).
        hosted.check_billing_permissions(
            sso,
            &tenant_no_plan,
            DatabaseRequestType::Update,
            Some(&object(json!({ "isEnabled": false }))),
        )?;
        hosted.check_billing_permissions(scim, &tenant_no_plan, DatabaseRequestType::Read, None)?;
        hosted.check_billing_permissions(
            scim,
            &tenant_no_plan,
            DatabaseRequestType::Delete,
            None,
        )?;

        // Operations met by every plan (Free or ungated) pass even without plan metadata.
        hosted.check_billing_permissions(
            incident,
            &tenant_no_plan,
            DatabaseRequestType::Create,
            None,
        )?;
        hosted.check_billing_permissions(
            cloud_account,
            &tenant_no_plan,
            DatabaseRequestType::Create,
            None,
        )?;
        hosted.check_billing_permissions(
            ai_agent,
            &tenant_no_plan,
            DatabaseRequestType::Read,
            None,
        )?;
        hosted.check_billing_permissions(
            ai_agent,
            &tenant_no_plan,
            DatabaseRequestType::Delete,
            None,
        )?;

        // Scale and Enterprise plans are allowed on ProjectSCIM & StatusPageSCIM; Free & Growth are refused.
        for scim_tbl in [scim, sp_scim] {
            for allowed_plan in [PlanType::Scale, PlanType::Enterprise] {
                let mut props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
                props.current_plan = Some(allowed_plan);
                hosted.check_billing_permissions(
                    scim_tbl,
                    &props,
                    DatabaseRequestType::Create,
                    None,
                )?;
            }
            for denied_plan in [PlanType::Free, PlanType::Growth] {
                let mut props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
                props.current_plan = Some(denied_plan);
                assert!(matches!(
                    hosted.check_billing_permissions(
                        scim_tbl,
                        &props,
                        DatabaseRequestType::Create,
                        None,
                    ),
                    Err(DbError::PaymentRequired(_))
                ));
            }
        }

        // Column-level billing gates enforce plan tier, while writing the default value stays allowed.
        let custom_css_col = find_column(status_page, "customCSS").ok_or("customCSS")?;
        let mut free_props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        free_props.current_plan = Some(PlanType::Free);
        assert!(matches!(
            hosted.check_column_billing_permission(
                status_page,
                custom_css_col,
                &json!("body { color: red; }"),
                &free_props,
                DatabaseRequestType::Update,
            ),
            Err(DbError::PaymentRequired(_))
        ));
        // Clearing customCSS back to empty string / null is allowed on Free plan.
        hosted.check_column_billing_permission(
            status_page,
            custom_css_col,
            &json!(""),
            &free_props,
            DatabaseRequestType::Update,
        )?;
        hosted.check_column_billing_permission(
            status_page,
            custom_css_col,
            &Value::Null,
            &free_props,
            DatabaseRequestType::Update,
        )?;
        let mut growth_props = free_props.clone();
        growth_props.current_plan = Some(PlanType::Growth);
        hosted.check_column_billing_permission(
            status_page,
            custom_css_col,
            &json!("body { color: red; }"),
            &growth_props,
            DatabaseRequestType::Update,
        )?;

        // Root, master admin, tenantless, and billing-disabled installs pass without plan metadata.
        let mut root = InteractionProps::root();
        root.tenant_id = Some(P1.to_string());
        hosted.check_billing_permissions(sso, &root, DatabaseRequestType::Create, None)?;

        let mut ma = tenant_no_plan.clone();
        ma.is_master_admin = true;
        hosted.check_billing_permissions(sso, &ma, DatabaseRequestType::Create, None)?;

        let mut tenantless = tenant_no_plan.clone();
        tenantless.tenant_id = None;
        hosted.check_billing_permissions(sso, &tenantless, DatabaseRequestType::Create, None)?;

        self_hosted.check_billing_permissions(
            sso,
            &tenant_no_plan,
            DatabaseRequestType::Create,
            None,
        )?;
        Ok(())
    }

    #[test]
    fn rbac_refuses_reads_in_nodes_exact_words() -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let service = find_table("Service").ok_or("Service")?;

        // 1. Missing read permission on Service matches Node's `getMissingPermissionRefusal` (#14173).
        let member_no_service = user_with_perms(P1, vec![UserPermission::allow("ReadAlert")]);
        let missing = rbac
            .check_query_permissions(
                service,
                &Map::new(),
                None,
                None,
                &member_no_service,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("expected missing permission refusal")?;
        assert_eq!(
            missing,
            DbError::NotAuthorized(
                "You do not have permission to read services. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Service, Service Admin, Service Member, Service Viewer.".to_string()
            )
        );

        // 2. Blocked owner on Service matches Node's `query on - projectId` sentence (#14173).
        let blocked_owner = user_with_perms(
            P1,
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::block("ProjectOwner").with_team(T1, Some("Ops")),
            ],
        );
        let blocked_read = rbac
            .check_query_permissions(
                service,
                &Map::new(),
                None,
                None,
                &blocked_owner,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or("expected blocked owner refusal")?;
        assert_eq!(
            blocked_read,
            DbError::NotAuthorized(
                "You do not have permissions to query on - projectId. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Service, Service Admin, Service Member, Service Viewer.".to_string()
            )
        );

        // 3. Direct table block refusal names PermissionHelper title and team (#13941, #14173).
        let held_blocked = RbacEngine::held_permissions_for(&blocked_owner, Some(P1));
        let table_block = rbac
            .check_table_permission(
                service,
                &blocked_owner,
                DatabaseRequestType::Read,
                &held_blocked,
            )
            .err()
            .ok_or("expected table block")?;
        assert_eq!(
            table_block,
            DbError::NotAuthorized(
                "You are not authorized to read Service because Project Owner is in the \"Ops\" team's permission block list.".to_string()
            )
        );

        // 4. Read-for-Write refusal matches Node's `getReadForWriteRefusal` (#14173).
        let edit_only = user_with_perms(P1, vec![UserPermission::allow("EditService")]);
        let held_edit = RbacEngine::held_permissions_for(&edit_only, Some(P1));
        let rfw = rbac
            .check_table_permission(service, &edit_only, DatabaseRequestType::Update, &held_edit)
            .err()
            .ok_or("expected read-for-write refusal")?;
        assert_eq!(
            rfw,
            DbError::NotAuthorized(
                "You do not have permission to update services: changing or deleting a record needs permission to read it too. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Service, Service Admin, Service Member, Service Viewer.".to_string()
            )
        );

        // 5. Table with no permissions for an operation uses `getNobodyMayRefusal` (#14173).
        let alert_feed = find_table("AlertFeed").ok_or("AlertFeed")?;
        let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        let held_owner = RbacEngine::held_permissions_for(&owner, Some(P1));
        let nobody = rbac
            .check_table_permission(alert_feed, &owner, DatabaseRequestType::Update, &held_owner)
            .err()
            .ok_or("expected nobody-may refusal")?;
        assert_eq!(
            nobody,
            DbError::NotAuthorized(
                "Alert Feed records cannot be updated through the Dashboard or the API: OneUptime keeps them itself.".to_string()
            )
        );
        Ok(())
    }

    #[test]
    fn multi_tenant_create_allows_project_and_refuses_tenant_scoped_tables(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rbac = RbacEngine::new();
        let project = find_table("Project").ok_or("Project")?;
        let incident = find_table("Incident").ok_or("Incident")?;
        let team_member = find_table("TeamMember").ok_or("TeamMember")?;

        let mut props = InteractionProps::for_user(U1, None::<String>);
        props.is_multi_tenant_request = true;
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![],
            global_permissions: vec!["User".into(), "Public".into(), "CurrentUser".into()],
        });

        // Dashboard Welcome / ProjectPicker sends `is-multi-tenant-query: true` on POST /api/project.
        let project_data = object(json!({"name": "First Project"}));
        let created = rbac.check_create_permission(project, &project_data, &props, vec![])?;
        assert_eq!(created.data["name"], json!("First Project"));

        // Tenant-scoped tables (e.g. Incident) still reject multi-tenant creates with 400 BadData.
        let incident_data = object(json!({"title": "Outage"}));
        let err = rbac
            .check_create_permission(incident, &incident_data, &props, vec![])
            .err()
            .ok_or("expected 400")?;
        assert_eq!(err.http_status(), 400);

        // TeamMember (`@AllowUserQueryWithoutTenant` + `is_multi_tenant_query_allowed`) allows
        // accepting/declining the caller's own invitation with `is-multi-tenant-query: true`,
        // strictly scoped to `userId = caller` and `CurrentUser`-writable columns.
        let accept_data = object(json!({"hasAcceptedInvitation": true}));
        let accepted = rbac.check_update_permission(
            team_member,
            &object(json!({"_id": P1})),
            &accept_data,
            &props,
        )?;
        assert_eq!(accepted.branches.len(), 1);
        assert_eq!(accepted.branches[0].query["userId"], json!(U1));

        // Refuses targeting another user's TeamMember row.
        let cross_user = rbac
            .check_update_permission(
                team_member,
                &object(json!({"_id": P1, "userId": U2})),
                &accept_data,
                &props,
            )
            .err()
            .ok_or("expected 422")?;
        assert_eq!(cross_user.http_status(), 422);

        // Refuses updating admin-only columns (e.g. `teamId`) via multi-tenant CurrentUser write.
        let admin_col = rbac
            .check_update_permission(
                team_member,
                &object(json!({"_id": P1})),
                &object(json!({"teamId": T1})),
                &props,
            )
            .err()
            .ok_or("expected 422")?;
        assert_eq!(admin_col.http_status(), 422);

        // `TeamMember` delete does not grant `CurrentUser`, so tenantless multi-tenant delete
        // is still refused with 422 NotAuthorized (never widens past table permissions).
        let delete_err = rbac
            .check_query_permissions(
                team_member,
                &object(json!({"_id": P1})),
                None,
                None,
                &props,
                DatabaseRequestType::Delete,
                None,
            )
            .err()
            .ok_or("expected 422")?;
        assert_eq!(delete_err.http_status(), 422);

        Ok(())
    }

    #[derive(Debug)]
    struct TestEditionGate {
        table_err: Option<&'static str>,
        column_err: Option<&'static str>,
    }

    impl EditionWriteGate for TestEditionGate {
        fn check_table_write(&self, _table_name: &str) -> Result<(), DbError> {
            match self.table_err {
                Some(msg) => Err(DbError::PaymentRequired(msg.to_string())),
                None => Ok(()),
            }
        }

        fn check_column_writes(
            &self,
            table_name: &str,
            data: &Map<String, Value>,
        ) -> Result<(), DbError> {
            if table_name == "StatusPage"
                && data.get("hidePoweredByOneUptimeBranding") == Some(&Value::Bool(true))
            {
                if let Some(msg) = self.column_err {
                    return Err(DbError::PaymentRequired(msg.to_string()));
                }
            }
            Ok(())
        }
    }

    #[test]
    fn edition_write_gate_enforces_table_and_column_writes_with_tighten_only_and_billing_bypass(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
        let status_page = find_table("StatusPage").ok_or("StatusPage")?;
        let gate = Arc::new(TestEditionGate {
            table_err: Some("license required"),
            column_err: Some("column license required"),
        });

        let rbac =
            RbacEngine::new().with_edition_gate(Arc::clone(&gate) as Arc<dyn EditionWriteGate>);
        let mut owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
        // Even with static is_enterprise_edition = true (enterprise binary), a lapsed gate refuses!
        owner.is_enterprise_edition = true;

        // 1. Create and ordinary update on ProjectSCIM are refused with 402 from the gate.
        let create_err = rbac
            .check_edition_permissions(
                scim,
                &owner,
                DatabaseRequestType::Create,
                Some(&object(json!({"name": "Okta"}))),
            )
            .err()
            .ok_or("expected 402 on create")?;
        assert_eq!(
            create_err,
            DbError::PaymentRequired("license required".to_string())
        );

        let update_err = rbac
            .check_edition_permissions(
                scim,
                &owner,
                DatabaseRequestType::Update,
                Some(&object(json!({"name": "Renamed"}))),
            )
            .err()
            .ok_or("expected 402 on update")?;
        assert_eq!(
            update_err,
            DbError::PaymentRequired("license required".to_string())
        );

        // 2. Tighten-only SCIM bearerToken rotation (>= 32 chars) bypasses the table gate.
        rbac.check_edition_permissions(
            scim,
            &owner,
            DatabaseRequestType::Update,
            Some(&object(
                json!({"bearerToken": "0123456789abcdef0123456789abcdef"}),
            )),
        )?;

        // 3. Reads and deletes bypass the edition write gate.
        rbac.check_edition_permissions(scim, &owner, DatabaseRequestType::Read, None)?;
        rbac.check_edition_permissions(scim, &owner, DatabaseRequestType::Delete, None)?;

        // 4. Column-level write gate refuses setting gated columns and allows clearing them.
        let col_err = rbac
            .check_edition_permissions(
                status_page,
                &owner,
                DatabaseRequestType::Update,
                Some(&object(json!({"hidePoweredByOneUptimeBranding": true}))),
            )
            .err()
            .ok_or("expected 402 on gated column")?;
        assert_eq!(
            col_err,
            DbError::PaymentRequired("column license required".to_string())
        );
        rbac.check_edition_permissions(
            status_page,
            &owner,
            DatabaseRequestType::Update,
            Some(&object(json!({"hidePoweredByOneUptimeBranding": false}))),
        )?;

        // 5. Billing-enabled deployments delegate to plan gates instead of the edition gate.
        let hosted = RbacEngine::new()
            .with_billing_enabled(true)
            .with_edition_gate(gate);
        hosted.check_edition_permissions(
            scim,
            &owner,
            DatabaseRequestType::Create,
            Some(&object(json!({"name": "Okta"}))),
        )?;

        Ok(())
    }
}
