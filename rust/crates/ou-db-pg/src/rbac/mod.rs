//! Multi-tenant RBAC, column ACLs, label & owned record scoping, per-record column
//! withholding, billing/edition gates, and sort/query/create/update permission checks.

#[cfg(test)]
mod copied_permissions_tests;
mod engine_columns_write;
mod engine_privileged_reads;
mod engine_query;
#[cfg(test)]
mod tests;

pub(crate) use engine_columns_write::is_protected;
pub use engine_columns_write::{columns_masked_when_read, kept_from_read_only_refusal};
use engine_columns_write::{is_disable_only_update, is_plan_gated_column_default};

use crate::deleted_resource_limits;
use crate::kept_columns;
use crate::labelled_references::{
    followed_references, labelled_references, FollowedReference, LabelJoin, LabelledReference,
};
use crate::metadata::{
    current_user_column, find_column, find_link_table_relation, find_relation, find_table,
    is_excluded_for_read, is_owner_only_column, is_parent_read_optional, is_replaced_on_create,
    is_retired_column, is_server_owned_on_create, is_server_owned_on_update, join_table_columns,
    operational_wildcard_for, other_parent_rule, parent_access_rule, parent_list_rule,
    target_table_of, BillingPlanGateRegistry, LinkTableRelation, OwnerTableEntry,
    OwnerTableRegistry, ParentAccessRule, ParentListRule, SYSTEM_SERVER_OWNED_COLUMNS,
};
use crate::owned_scope::{
    narrows_records, owned_records_condition, owned_through, ABOUT_THE_PROJECT,
};
use crate::pending_invitee_profiles;
use crate::props::{
    DatabaseRequestType, DbError, InteractionProps, PlanType, UserPermission, UserType,
};
use crate::query::{
    compile_branches_where, extract_uuid, is_selected, validate_uuid, ParamBinder, ScopePredicate,
    ScopedQueryBranch,
};
use crate::record_actor::is_decided_by_server;
use crate::record_memory::check_asked_of_projects;
use crate::related_columns::{
    check_owner_only_filter, check_owner_only_names, is_held_to_caller, is_held_to_its_own_read,
    is_read_by_every_reader_of_relation, owner_only_refusal, owner_only_relation_refusal,
    owner_only_sort_refusal, related_reach,
};
use crate::relation_id;
use crate::server_products::ServerProducts;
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

/// Why such a create whose row names another project than the request is refused
/// (`CreatePermission.PROJECT_MISMATCH_MESSAGE`).
pub const PROJECT_MISMATCH_MESSAGE: &str =
    "The project ID in the request body does not match the project in the 'tenantid' header.";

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
pub(crate) const LAST_MODIFIED_BY_USER_RELATION: &str = "lastModifiedByUser";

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

/// Secrets a create answers once though nobody may read them, beside the columns that say so
/// (`shownOnce`): the token an identity provider signs in to a SCIM connection with.
const ANSWERED_ONCE_BY_A_CREATE: &[(&str, &str)] = &[
    ("ProjectSCIM", "bearerToken"),
    ("StatusPageSCIM", "bearerToken"),
];

/// A created record as whoever created it is answered it: with its empty columns as `null`, as a
/// read of it answers them, and without the columns nobody may read, which no read gives them
/// later either - the tokens in a subscriber's links, the password of a mail server. A secret
/// OneUptime makes and answers once, to the create, stays.
pub fn answer_of_create(
    table: &PgTableDescriptor,
    record: Map<String, Value>,
) -> Map<String, Value> {
    created_record_with(table, record, |_| false, false)
}

/// The same as [`answer_of_create`], narrowed to the columns and relations the caller's own
/// permissions allow them to read when creating a tenant-scoped record. Prevents create-only roles
/// (for example `CreateProjectWorkflow` without read rights on `webhookSecretKey`) from receiving
/// readable-by-others secrets in the create response.
pub fn answer_of_create_for_caller(
    table: &PgTableDescriptor,
    mut record: Map<String, Value>,
    props: &InteractionProps,
) -> Map<String, Value> {
    if props.reads_everything() {
        return answer_of_create_to_administrator(table, record);
    }
    let Some(project_id) = props.normalized_tenant_id() else {
        return answer_of_create(table, record);
    };
    if table.tenant_column.is_none() {
        return answer_of_create(table, record);
    }
    let held = RbacEngine::held_permissions_for(props, Some(&project_id));
    let read = DatabaseRequestType::Read;
    let is_read = |column: &PgColumnDescriptor| {
        if is_excluded_for_read_with_props(column.name, props) {
            return !effective_column_permissions(table, column, read).is_empty();
        }
        let readers = effective_column_permissions(table, column, read);
        !readers.is_empty() && held.reads_column(table, &readers)
    };
    record.retain(
        |name, _| match (find_column(table, name), find_relation(table, name)) {
            (Some(column), _) => {
                let answered_once = column.shown_once
                    || ANSWERED_ONCE_BY_A_CREATE.contains(&(table.table_name, column.name));
                name == "_id" || answered_once || is_read(column)
            }
            (None, Some(relation)) => {
                let readers = effective_relation_permissions(table, relation, read);
                !readers.is_empty() && held.reads_column(table, &readers)
            }
            (None, None) => true,
        },
    );
    for column in table.columns() {
        if !record.contains_key(column.name) && is_read(column) {
            record.insert(column.name.to_string(), Value::Null);
        }
    }
    record
}

/// The same for an administrator of the installation, who may read what no permission reads: also
/// with its switches, such as whether a probe is a global one, and with what a record holds that
/// only administrators create (a global SSO provider, a reseller's plan). Never with a secret,
/// nor with what OneUptime makes for itself (a salt).
pub fn answer_of_create_to_administrator(
    table: &PgTableDescriptor,
    record: Map<String, Value>,
) -> Map<String, Value> {
    let is_theirs = RbacEngine::table_permissions(table, DatabaseRequestType::Create).is_empty();
    let is_answered = |column: &PgColumnDescriptor| {
        (is_theirs || column.column_type == Some("Boolean"))
            && !column.is_kept_secret()
            && (!column.computed || is_excluded_for_read(column.name))
    };
    created_record_with(table, record, is_answered, is_theirs)
}

/// `record` with the columns and relations a permission reads, the columns `is_answered` lets in
/// besides, and every relation where `with_relations`.
fn created_record_with(
    table: &PgTableDescriptor,
    mut record: Map<String, Value>,
    is_answered: impl Fn(&PgColumnDescriptor) -> bool,
    with_relations: bool,
) -> Map<String, Value> {
    let read = DatabaseRequestType::Read;
    let is_read = |column: &PgColumnDescriptor| {
        !effective_column_permissions(table, column, read).is_empty() || is_answered(column)
    };
    record.retain(
        |name, _| match (find_column(table, name), find_relation(table, name)) {
            (Some(column), _) => {
                let answered_once = column.shown_once
                    || ANSWERED_ONCE_BY_A_CREATE.contains(&(table.table_name, column.name));
                name == "_id" || answered_once || is_read(column)
            }
            (None, Some(relation)) => {
                with_relations || !effective_relation_permissions(table, relation, read).is_empty()
            }
            (None, None) => true,
        },
    );
    for column in table.columns() {
        if !record.contains_key(column.name) && is_read(column) {
            record.insert(column.name.to_string(), Value::Null);
        }
    }
    record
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
pub(crate) fn labelled_parent_list(
    table: &PgTableDescriptor,
) -> Option<(ParentListRule, LabelJoin)> {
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
/// resource whose telemetry it is) carries none, a row naming none there staying. A resource, or a
/// parent of a list, that is deleted counts by the labels it carried
/// ([`deleted_resource_limits`]). A row that is to say what it is about, and says nothing, is left
/// out ([`crate::owned_scope::SaysKind`]). A record without labels that the row follows
/// ([`followed_references`]) is one the block leaves itself.
fn blocked_labels_condition_for_unlabelled(
    table: &PgTableDescriptor,
    label_ids: &[Uuid],
) -> Vec<ScopePredicate> {
    left_by_a_block(table, followed_references(table), label_ids)
}

/// [`blocked_labels_condition_for_unlabelled`], of a row that follows `followed`.
fn left_by_a_block(
    table: &PgTableDescriptor,
    followed: &[FollowedReference],
    label_ids: &[Uuid],
) -> Vec<ScopePredicate> {
    let on_no_parent = labelled_parent_list(table)
        .into_iter()
        .flat_map(|(list, labels)| on_none_carrying(&list, labels, label_ids));
    let naming_none = references_of(table).into_iter().map(|mut reference| {
        if deleted_resource_limits::can_name_deleted(table, reference.column) {
            reference
                .kinds
                .push(deleted_resource_limits::labels_of_deleted());
        }
        ScopePredicate::KeyLinkedToNoLabel {
            column: reference.column.to_string(),
            kinds: reference.kinds,
            label_ids: label_ids.to_vec(),
        }
    });
    let saying_a_kind = owned_through(table.table_name)
        .filter(|_| !label_ids.is_empty())
        .and_then(|model| Some(model.says_kind?.one_of(model.kinds())));
    let following_one_left = followed.iter().map(|reference| {
        let left = left_by_a_block(reference.table, &reference.through, label_ids);
        following_or_none(table, reference, left)
    });
    on_no_parent
        .chain(naming_none)
        .chain(saying_a_kind)
        .chain(following_one_left)
        .collect()
}

/// The rows whose record, the one without labels that `reference` names, meets `predicates`.
fn following(reference: &FollowedReference, predicates: Vec<ScopePredicate>) -> ScopePredicate {
    ScopePredicate::ParentReadable {
        child_fk_column: reference.column.to_string(),
        parent_table: reference.table.table_name.to_string(),
        parent_predicates: predicates,
    }
}

/// [`following`], and the rows of `table` that name no such record.
fn following_or_none(
    table: &PgTableDescriptor,
    reference: &FollowedReference,
    predicates: Vec<ScopePredicate>,
) -> ScopePredicate {
    let following = following(reference, predicates);
    if find_column(table, reference.column).is_some_and(|column| !column.nullable) {
        return following;
    }
    let naming_none = ScopePredicate::AllColumnsNull(vec![reference.column.to_string()]);
    ScopePredicate::Or(vec![naming_none, following])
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
/// alone (Node's `TelemetryExceptionService.addExceptionScope`). A row that says what it is about
/// names no labelled record where that is of a kind such a grant reaches every record of
/// ([`reached_by_every_label`]). A row that follows a record without labels
/// ([`followed_references`]) names what that one names.
///
/// `None` for a model whose rows name no labelled record (`IncidentState`, `IncidentSeverity`,
/// `AlertState`, `AlertSeverity`, `MonitorStatus`, the note templates): they are about none of
/// them, and the grant reaches every one (#14487).
pub(crate) fn granted_labels_condition_for_unlabelled(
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
    reached_by_labels(table, followed_references(table), label_ids)
}

/// [`granted_labels_condition_for_unlabelled`], of a row that follows `followed`.
fn reached_by_labels(
    table: &PgTableDescriptor,
    followed: &[FollowedReference],
    label_ids: &[Uuid],
) -> Option<ScopePredicate> {
    let names_none_itself =
        labelled_references(table).is_empty() && labelled_parent_list(table).is_none();
    match followed {
        [] if names_none_itself => return None,
        // All it can be about is what the one record it follows is: reached with that one, which
        // is asked for once then.
        [only] if names_none_itself => {
            let reached = reached_by_labels(only.table, &only.through, label_ids)?;
            return Some(following_or_none(table, only, vec![reached]));
        }
        _ => {}
    }
    let mut ways = vec![naming_no_labelled_record(table, followed, label_ids)];
    ways.extend(carrying_one_of(table, followed, label_ids));
    Some(ScopePredicate::Or(ways))
}

/// The rows of `table` that are about no labelled record: they name none, are on no parent, and the
/// records they follow are about none either. A row whose parent is deleted is still about that one,
/// for a grant that did not reach it: unless the parent carried one of `label_ids`, or no label.
fn naming_no_labelled_record(
    table: &PgTableDescriptor,
    followed: &[FollowedReference],
    label_ids: &[Uuid],
) -> ScopePredicate {
    let says_kind =
        owned_through(table.table_name).and_then(|model| Some((model, model.says_kind?)));
    let naming_none = match says_kind {
        Some((model, says)) => {
            says.one_of(model.kinds().filter(|kind| reached_by_every_label(kind)))
        }
        None => {
            let keys = labelled_references(table).iter();
            let keys = keys.map(|reference| reference.column.to_string());
            ScopePredicate::AllColumnsNull(keys.collect())
        }
    };
    let on_no_parent = labelled_parent_list(table)
        .into_iter()
        .flat_map(|(list, _)| {
            [
                label_condition(&list, Vec::new(), false),
                was_on_none_or_one_carrying(label_ids),
            ]
        });
    let following_such = followed.iter().map(|reference| {
        let naming_none = naming_no_labelled_record(reference.table, &reference.through, label_ids);
        following_or_none(table, reference, vec![naming_none])
    });
    let others: Vec<ScopePredicate> = on_no_parent.chain(following_such).collect();
    if others.is_empty() {
        return naming_none;
    }
    ScopePredicate::And(std::iter::once(naming_none).chain(others).collect())
}

/// The rows of `table` that carry one of `label_ids`, a way each: a parent of theirs carries it, a
/// labelled record they name, or a record they follow.
fn carrying_one_of(
    table: &PgTableDescriptor,
    followed: &[FollowedReference],
    label_ids: &[Uuid],
) -> Vec<ScopePredicate> {
    let on_one_parent = labelled_parent_list(table)
        .map(|(list, labels)| label_condition(&list, vec![carrying(labels, label_ids)], true));
    let naming_one =
        labelled_references(table)
            .iter()
            .map(|reference| ScopePredicate::KeyLinkedToAnyLabel {
                column: reference.column.to_string(),
                kinds: reference.kinds.clone(),
                label_ids: label_ids.to_vec(),
            });
    let following_one = followed.iter().map(|reference| {
        let ways = carrying_one_of(reference.table, &reference.through, label_ids);
        following(reference, vec![ScopePredicate::Or(ways)])
    });
    on_one_parent
        .into_iter()
        .chain(naming_one)
        .chain(following_one)
        .collect()
}

/// Whether a grant limited to labels reaches every record of `kind`, whatever the labels: the
/// project itself, and a kind that carries none and names no record that does.
fn reached_by_every_label(kind: &str) -> bool {
    kind == ABOUT_THE_PROJECT
        || find_table(kind).is_some_and(|table| {
            table.access_control_column.is_none()
                && labelled_references(table).is_empty()
                && labelled_parent_list(table).is_none()
                && followed_references(table).is_empty()
        })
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

/// Whether a caller holding `held` reads any record of `kind`: its read, and no block on all of it.
fn reads_some_of(kind: &PgTableDescriptor, held: &HeldPermissions) -> bool {
    let readers = kind.read_permissions();
    let wildcard = operational_wildcard_for(kind, DatabaseRequestType::Read);
    held.block_clause(readers).is_none() && held.is_granted_any(readers, wildcard)
}

/// What the reads of the two records a row may belong to leave of a table's rows (`other` is its
/// `other_parent_rule`): of a row that names no such record, what `on_parent` does, its parent's;
/// of one that does, whatever `of_other` leaves of those records - none of them, when the caller
/// reads none.
fn on_either_parent(
    other: &ParentAccessRule,
    on_parent: Option<ScopePredicate>,
    of_other: Option<Vec<ScopePredicate>>,
) -> Option<ScopePredicate> {
    let key = &other.parent_fk_column;
    let reads_every_other = of_other.as_ref().is_some_and(Vec::is_empty);
    if on_parent.is_none() && reads_every_other {
        return None;
    }
    let naming_no_other = ScopePredicate::AllColumnsNull(vec![key.clone()]);
    let under_parent = match on_parent {
        Some(on_parent) => ScopePredicate::And(vec![naming_no_other, on_parent]),
        None => naming_no_other,
    };
    Some(match of_other {
        Some(parent_predicates) => ScopePredicate::Or(vec![
            under_parent,
            ScopePredicate::ParentReadable {
                child_fk_column: key.clone(),
                parent_table: other.parent_table.clone(),
                parent_predicates,
            },
        ]),
        None => under_parent,
    })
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
                let labels = LabelJoin {
                    join_table,
                    source_fk,
                    target_fk,
                };
                conditions.extend(on_none_carrying(list, labels, &label_ids));
            }
            other => reached.push(other),
        }
    }
    if !reached.is_empty() {
        conditions.push(list_condition(list, reached, (true, true)));
    }
    conditions
}

/// The rows on none of the parents `list` names that carries one of `label_ids`, and that were on
/// none that did before it was deleted, and its line in the list with it
/// ([`deleted_resource_limits`]).
fn on_none_carrying(
    list: &ParentListRule,
    labels: LabelJoin,
    label_ids: &[Uuid],
) -> [ScopePredicate; 2] {
    let LabelJoin {
        join_table,
        source_fk,
        target_fk,
    } = deleted_resource_limits::labels_of_deleted();
    [
        label_condition(list, vec![carrying(labels, label_ids)], false),
        ScopePredicate::NotHasAnyLabel {
            join_table,
            source_fk,
            target_fk,
            label_ids: label_ids.to_vec(),
        },
    ]
}

/// The rows that were on no parent with labels that is deleted, and those of which one such parent
/// carried one of `label_ids`.
fn was_on_none_or_one_carrying(label_ids: &[Uuid]) -> ScopePredicate {
    let labels = deleted_resource_limits::labels_of_deleted();
    let on_none = ScopePredicate::LinkedToNothing {
        join_table: labels.join_table.clone(),
        source_fk: labels.source_fk.clone(),
    };
    ScopePredicate::Or(vec![on_none, carrying(labels, label_ids)])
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
        Self::of_rows(rows.to_vec(), global_permissions)
    }

    /// [`Self::from_rows`], of rows copied already.
    pub(crate) fn of_rows(rows: Vec<UserPermission>, global_permissions: &[String]) -> Self {
        let mut held = Self::default();

        for gp in global_permissions {
            held.allowed.insert(gp.clone());
            held.allowed_project_wide.insert(gp.clone());
        }

        for row in &rows {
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

        held.rows = rows;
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

    /// The words for the block that takes one of `accepted` away on every record, with each team
    /// that sets it. `None` when none does.
    pub fn block_clause(&self, accepted: &[&str]) -> Option<String> {
        let (blocked, teams) = self.find_table_wide_block(accepted)?;
        let teams: Vec<&str> = teams.iter().map(String::as_str).collect();
        Some(block_refusal_clause(
            permission_display_title(&blocked),
            &teams,
        ))
    }

    /// Whether a column or relation of `table` that `readers` read is one the caller reads (Node's
    /// `ColumnPermissions.getModelColumnsByPermissions`): one of its readers is held, none is
    /// blocked with no labels, and the table's operational wildcard counts for a column that lets
    /// in everybody its table does.
    pub(crate) fn reads_column(&self, table: &PgTableDescriptor, readers: &[&str]) -> bool {
        let wildcard = column_wildcard_for(table, DatabaseRequestType::Read, readers);
        self.find_table_wide_block(readers).is_none() && self.is_granted_any(readers, wildcard)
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
    /// Columns restricted to rows carrying at least one of these label UUIDs: the row's own, or, on
    /// a table without labels, what a grant limited to them reaches
    /// ([`granted_labels_condition_for_unlabelled`]).
    pub columns_kept_to_labels: HashMap<String, Vec<Uuid>>,
    /// Columns restricted to rows owned by caller (`user_id` or strictly grant-row `team_ids`).
    pub columns_kept_to_owners: HashMap<String, (Option<Uuid>, Vec<Uuid>)>,
}

impl ColumnWithholdingPlan {
    /// Returns `true` when no columns need per-record withholding.
    pub fn is_empty(&self) -> bool {
        self.columns_kept_to_labels.is_empty() && self.columns_kept_to_owners.is_empty()
    }

    /// Adds `other`'s rules to this plan: a column kept back by either is kept back, on the
    /// labels and owners of both. Labels and teams belong to one project each, so a row of one
    /// project is weighed by that project's labels and teams alone; a column one project keeps
    /// and another does not is kept back in both.
    fn merge(&mut self, other: &ColumnWithholdingPlan) {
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
        for (column, (user, teams)) in &other.columns_kept_to_owners {
            let entry = self
                .columns_kept_to_owners
                .entry(column.clone())
                .or_insert((*user, Vec::new()));
            entry.0 = entry.0.or(*user);
            add(&mut entry.1, teams);
        }
    }

    fn record_withholding(
        &mut self,
        name: &str,
        labels: Option<std::collections::BTreeSet<Uuid>>,
        teams: Option<std::collections::BTreeSet<Uuid>>,
        props: &InteractionProps,
    ) {
        if let Some(labels) = labels {
            self.columns_kept_to_labels
                .insert(name.to_string(), labels.into_iter().collect());
        }
        if let Some(teams) = teams {
            let caller = props.user_id.as_deref();
            let caller = caller.and_then(|id| Uuid::parse_str(id.trim()).ok());
            self.columns_kept_to_owners
                .insert(name.to_string(), (caller, teams.into_iter().collect()));
        }
    }

    /// Leaves `column` out of the records the caller reads by other grants than those that read it:
    /// the ones carrying none of their labels, and the ones nobody of theirs owns (Node's
    /// `AccessControlPermission.getColumnsKeptToLabels` and `OwnedScopePermission
    /// .getColumnsKeptToOwners`). Grants alone are weighed: a block with labels takes the records
    /// it names away from the read, and no column.
    fn hold_to_readers(
        &mut self,
        table: &PgTableDescriptor,
        column: &PgColumnDescriptor,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) {
        let (labels, teams) = match kept_columns::kept_to_labels(table, column, props, held) {
            Some(grant) => (Some(grant.label_ids), grant.owned_team_ids),
            None => (
                None,
                kept_columns::read_where_owned(table, column, props, held),
            ),
        };
        self.record_withholding(column.name, labels, teams, props);
    }

    /// Same as [`Self::hold_to_readers`] for a relation (`#21314`): leaves a selected relation out
    /// of rows the caller reads only by wider grants than those that read the relation.
    fn hold_relation_to_readers(
        &mut self,
        table: &PgTableDescriptor,
        rel: &PgRelationDescriptor,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) {
        let (labels, teams) = match kept_columns::kept_to_labels_relation(table, rel, props, held) {
            Some(grant) => (Some(grant.label_ids), grant.owned_team_ids),
            None => (
                None,
                kept_columns::read_where_owned_relation(table, rel, props, held),
            ),
        };
        self.record_withholding(rel.property_name, labels, teams, props);
    }

    /// Strips withheld columns from `row` given the row's label IDs and owner user/team IDs.
    #[cfg(any(test, feature = "testing"))]
    pub fn apply_to_row(
        &self,
        row: &mut Map<String, Value>,
        row_label_ids: &[Uuid],
        row_owner_user_ids: &[Uuid],
        row_owner_team_ids: &[Uuid],
    ) {
        self.apply_to_row_with_owned(
            row,
            |labels| row_label_ids.iter().any(|id| labels.contains(id)),
            row_owner_user_ids,
            row_owner_team_ids,
            false,
        );
    }

    /// Strips withheld columns from `row`, which a grant limited to some labels reaches when
    /// `is_reached_by` them, treating `row_is_owned` rows (such as unattributed or project-scoped
    /// `@OwnedThrough` rows) as satisfying any `Owned`-scoped grant.
    pub fn apply_to_row_with_owned(
        &self,
        row: &mut Map<String, Value>,
        is_reached_by: impl Fn(&[Uuid]) -> bool,
        row_owner_user_ids: &[Uuid],
        row_owner_team_ids: &[Uuid],
        row_is_owned: bool,
    ) {
        for (col, allowed_labels) in &self.columns_kept_to_labels {
            let label_ok = is_reached_by(allowed_labels);
            let owner_ok = self
                .columns_kept_to_owners
                .get(col)
                .is_some_and(|(uid, tids)| {
                    row_is_owned
                        || uid.is_some_and(|u| row_owner_user_ids.contains(&u))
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
            let owner_ok = row_is_owned
                || uid.is_some_and(|u| row_owner_user_ids.contains(&u))
                || tids.iter().any(|t| row_owner_team_ids.contains(t));
            if !owner_ok {
                row.remove(col);
            }
        }
    }
}

/// Result of running the full RBAC pipeline for a Read/Update/Delete query.
#[derive(Debug, Clone)]
pub struct RbacQueryResult {
    /// One or more scoped query branches (multiple for multi-tenant reads, ORed in SQL).
    pub branches: Vec<ScopedQueryBranch>,
    /// Per-record column withholding plan (populated for reads). For a read across projects,
    /// every project's plan at once.
    pub withholding: ColumnWithholdingPlan,
}

impl RbacQueryResult {
    /// A read, or a write, that reaches no record, whatever `query` asks for.
    fn of_none(query: Map<String, Value>) -> Self {
        Self {
            branches: vec![ScopedQueryBranch {
                query,
                scope_predicates: vec![ScopePredicate::False],
            }],
            withholding: ColumnWithholdingPlan::default(),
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

/// The column of `table` that names the project a record belongs to. A project has none: what
/// stands for it is its own id.
fn project_column(table: &PgTableDescriptor) -> Option<&'static str> {
    table.tenant_column.filter(|&column| column != "_id")
}

/// Node's `stampTenantOnCreate`: a record made in a project is saved in that project, whatever
/// project the request, or a hook, put on it. The project of a new project is not the request's.
pub(crate) fn stamp_tenant_on_create(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
    props: &InteractionProps,
) {
    if let Some((column, project)) = project_column(table).zip(props.normalized_tenant_id()) {
        let project = Uuid::parse_str(&project).map_or(project, |id| id.to_string());
        data.insert(column.to_string(), Value::String(project));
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

/// The projects a read across projects asks, by their IDs in order: those a request across
/// projects holds the caller's permissions in, or, of a person who names no project, every
/// project they are in.
fn projects_read_across(props: &InteractionProps) -> BTreeSet<&str> {
    if props.is_multi_tenant_request {
        return props
            .user_tenant_access_permission
            .keys()
            .map(String::as_str)
            .collect();
    }
    let global = props.user_global_access_permission.as_ref();
    global
        .map(|global| global.project_ids.iter().map(String::as_str).collect())
        .unwrap_or_default()
}

/// Whether the caller is in no project, as far as the request knows.
fn is_in_no_project(props: &InteractionProps) -> bool {
    let global = props.user_global_access_permission.as_ref();
    props.user_tenant_access_permission.is_empty()
        && global.is_none_or(|global| global.project_ids.is_empty())
}

/// Holds `query` to `project`, the one the request names, whatever project the query names: Node
/// replaces the filter (`TenantPermission.addTenantScopeToQuery`). Only a project asked for by its
/// own id is that project or none: whether the query asks for `project` at all.
fn hold_to_project(
    table: &PgTableDescriptor,
    query: &mut Map<String, Value>,
    project: String,
) -> Result<bool, DbError> {
    let Some(column) = table.tenant_column else {
        return Ok(true);
    };
    let is_asked_for = match query.get(column).filter(|_| column == "_id") {
        Some(filter) => projects_the_filter_keeps(table, filter)?.keeps(&project),
        None => true,
    };
    query.insert(column.to_string(), Value::String(project));
    Ok(is_asked_for)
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
    /// Optional server-wide product switches (`ServerProducts`, #7479).
    pub(super) server_products: Option<ServerProducts>,
}
