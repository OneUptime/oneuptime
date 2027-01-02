//! What a caller's grants to create a model reach, asked of a record as it will be saved
//! (Node's `CreateScopePermission`, asked through `DatabaseService.checkCreateScope` and
//! `checkCreateScopeOf`). `PgService`'s creates ask it themselves; a domain flow that adds a
//! record on a caller's behalf around them asks it with `PgService::check_create_scope_of`.

use crate::labelled_references::{
    followed_references, labelled_references, FollowedReference, LabelJoin,
};
use crate::metadata::{find_table, operational_wildcard_for, parent_list_rule, OwnerTableRegistry};
use crate::owned_scope::{narrows_records, owned_through, parents_plural_name_of};
use crate::project_references::{resolve_reference_id, resolve_reference_ids};
use crate::props::{
    DatabaseRequestType, DbError, InteractionProps, PermissionScope, UserPermission,
};
use crate::rbac::RbacEngine;
use crate::service::{unhooked_root, PgService};
use crate::table_permission::{block_refusal_clause, label_blocking_permissions};
use crate::update_scope::LabelColumns;
use ou_config::each_once;
use ou_schema_ir::{permission_display_title, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// A record a domain flow is creating, not saved yet, that the row it asks
/// `PgService::check_create_scope_of` about names (Node's `PendingRecord`): the incident whose
/// owners are picked in its create form, the on-call policy created with its first escalation
/// rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRecord {
    /// Its table, as `find_table` names it.
    pub table_name: &'static str,
    /// Its id, the one the row names it by.
    pub id: Uuid,
    /// The labels it is created with.
    pub label_ids: Vec<Uuid>,
    /// Whether its creator becomes one of its owners once it is saved (Node's
    /// `DatabaseService.autoOwnerOnCreate`).
    pub owned_by_creator: bool,
}

impl PgService {
    /// Node's `DatabaseService.checkCreateScopeOf`, of the caller's grants scoped to Owned
    /// (`check_owned_create`): whether the caller's grants to create `table` reach `row`, a
    /// record a domain flow adds for the caller without `create` - the owners picked in an
    /// incident's or an alert's create form (`OwnerRuleAssignment`), an on-call policy's first
    /// escalation rule, an episode's members. Call it on the row as it will be saved and before
    /// saving it, and before saving `pending` - the record the row names that is not saved yet -
    /// so a row the grants do not reach refuses the whole flow rather than being dropped after
    /// it. A pending record its creator will own counts as a parent the caller owns. Root and
    /// master admin callers are let through, and `PgService::create` asks the same of the
    /// record it creates.
    pub async fn check_create_scope_of(
        &self,
        table: &PgTableDescriptor,
        row: &Map<String, Value>,
        props: &InteractionProps,
        pending: Option<&PendingRecord>,
    ) -> Result<(), DbError> {
        let owned_parent_ids: Vec<String> = pending
            .filter(|pending| pending.owned_by_creator)
            .map(|pending| pending.id.to_string())
            .into_iter()
            .collect();
        self.check_label_create_scope(table, row, props, (&owned_parent_ids, pending))
            .await?;
        self.check_owned_create(table, row, props, &owned_parent_ids)
            .await
    }
}

/// What a caller's permissions to create, or to update, a model reach (Node's `CreateScope`, from
/// `CreateScopePermission.getWriteScope`): read from the allow rows that grant the write, as the
/// record rule reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateScope {
    /// A permission for the write that reaches the whole project.
    pub is_project_wide: bool,
    /// The labels the permissions are limited to, in lower case, when none reaches the whole
    /// project and some are limited to labels.
    pub granted_label_ids: Vec<String>,
    /// Every permission for it is limited to the records the caller owns.
    pub is_owned_only: bool,
    /// Some of the permissions are limited to labels and the others to owned records: a record
    /// carrying none of the labels is reached all the same when it is one its creator, or the
    /// teams of those others, own.
    pub is_owned_beside_labels: bool,
    /// The teams of the permissions limited to owned records - every one (`is_owned_only`), or
    /// the ones beside labels - in lower case.
    pub owned_team_ids: Vec<String>,
    /// The blocks with labels on the model's permissions for the write.
    pub labelled_blocks: Vec<UserPermission>,
}

/// Node's `CreateScopePermission.getCreateScope`: what the caller's permissions to create `table`
/// reach.
pub fn create_scope(table: &PgTableDescriptor, props: &InteractionProps) -> CreateScope {
    write_scope(table, props, DatabaseRequestType::Create)
}

/// Node's `CreateScopePermission.getWriteScope`: what the caller's permissions to create or to
/// update (`op`) `table` reach, read the same way - an update that changes the labels a record
/// carries is held to its update permission's scope (`update_scope`) as a create is to its
/// create permission's. A row over the whole project reaches every record, and so does a row
/// scoped to Owned where the scope narrows nothing of the record (`narrows_records`).
pub(crate) fn write_scope(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> CreateScope {
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let names = RbacEngine::table_permissions(table, op);
    let wildcard = operational_wildcard_for(table, op);
    let mut granting = names.to_vec();
    if let Some(wildcard) = wildcard {
        if !granting.is_empty() && !granting.contains(&wildcard) && !held.blocked.contains(wildcard)
        {
            granting.push(wildcard);
        }
    }
    let grant_rows: Vec<&UserPermission> = held
        .rows
        .iter()
        .filter(|row| row.is_allow_row() && granting.contains(&row.permission.as_str()))
        .collect();
    let is_owned = |row: &&UserPermission| row.scope == Some(PermissionScope::Owned);
    let owned_reaches_everything = !narrows_records(table, op);
    let is_project_wide = grant_rows
        .iter()
        .any(|row| row.is_project_wide() || (owned_reaches_everything && is_owned(row)));
    let (label_rows, owned_rows): (Vec<&UserPermission>, Vec<&UserPermission>) = if is_project_wide
    {
        (Vec::new(), Vec::new())
    } else {
        (
            grant_rows
                .iter()
                .filter(|row| !is_owned(row) && row.has_labels())
                .copied()
                .collect(),
            grant_rows
                .iter()
                .filter(|row| is_owned(row))
                .copied()
                .collect(),
        )
    };
    let blocking = label_blocking_permissions(&held, names, wildcard);
    let labelled_blocks: Vec<UserPermission> = held
        .rows
        .iter()
        .filter(|row| {
            row.is_block_row() && row.has_labels() && blocking.contains(&row.permission.as_str())
        })
        .cloned()
        .collect();
    let is_owned_only = !is_project_wide && !grant_rows.is_empty() && label_rows.is_empty();
    let is_owned_beside_labels = !label_rows.is_empty() && !owned_rows.is_empty();
    let owned_team_ids = if is_owned_only {
        team_ids_of(grant_rows.iter().copied())
    } else if is_owned_beside_labels {
        team_ids_of(owned_rows.iter().copied())
    } else {
        Vec::new()
    };
    let mut granted_label_ids: Vec<String> = Vec::new();
    for label in label_rows.iter().flat_map(|row| &row.label_ids) {
        let label = label.trim().to_lowercase();
        if !label.is_empty() && !granted_label_ids.contains(&label) {
            granted_label_ids.push(label);
        }
    }
    CreateScope {
        is_project_wide,
        granted_label_ids,
        is_owned_only,
        is_owned_beside_labels,
        owned_team_ids,
        labelled_blocks,
    }
}

/// The teams `rows` are granted on, each once, in lower case (`getTeamIdsOfRows`).
fn team_ids_of<'a>(rows: impl IntoIterator<Item = &'a UserPermission>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for row in rows {
        let Some(team_id) = row
            .team_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let team_id = team_id.to_lowercase();
        if !out.contains(&team_id) {
            out.push(team_id);
        }
    }
    out
}

/// Why a create its permissions limited to owned records do not reach is refused (Node's
/// `OwnedCreateRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnedCreateRefusal {
    /// The record would be owned by its creator, and the caller is no person.
    NotAPerson,
    /// The parent it names is owned by neither the caller nor the grants' teams.
    NotOwned,
}

/// Node's `CreateScopePermission.describeLabels`: `the label "Payments"`, `the labels "A", "B"`.
fn describe_labels(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    match quoted.as_slice() {
        [only] => format!("the label {only}"),
        _ => format!("the labels {}", quoted.join(", ")),
    }
}

impl PgService {
    /// Node's `CreateScopePermission.checkCreateScope`, of the caller's grants limited to labels
    /// and blocks with labels: a create every permission of which is limited to labels makes a
    /// record carrying one of them - a model that carries labels by its own labels, one that does
    /// not by those of the labelled records it names (an incident's note by its incident; one
    /// naming no labelled record is about none of them) - or, beside permissions limited to owned
    /// records, one its creator or those permissions' teams own; and a block with labels on one
    /// of the model's create permissions refuses a record carrying one of its labels. `pending`,
    /// the record the row names that is not saved yet, carries the labels it is created with. The
    /// grants limited to owned records alone are `check_owned_create`'s. Root and master admin
    /// callers are left alone.
    pub(crate) async fn check_label_create_scope(
        &self,
        table: &PgTableDescriptor,
        row: &Map<String, Value>,
        props: &InteractionProps,
        (owned_parent_ids, pending): (&[String], Option<&PendingRecord>),
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let scope = create_scope(table, props);
        if scope.granted_label_ids.is_empty() && scope.labelled_blocks.is_empty() {
            return Ok(());
        }
        let record_labels = self.record_label_ids(table, row, pending).await?;
        let block = self
            .labelled_block_clause(&scope.labelled_blocks, record_labels.as_ref(), props)
            .await?;
        if let Some(block) = block {
            return Err(DbError::NotAuthorized(format!(
                "You are not authorized to create this {} because {block}.",
                table.singular_name
            )));
        }
        if scope.granted_label_ids.is_empty() {
            return Ok(());
        }
        let has_labels = table.access_control_column.is_some();
        let is_about_no_labelled_record = !has_labels && record_labels.is_none();
        let carries = scope.granted_label_ids.iter().any(|label| {
            record_labels
                .as_ref()
                .is_some_and(|labels| labels.contains(label))
        });
        if is_about_no_labelled_record || carries {
            return Ok(());
        }
        let refusal = if scope.is_owned_beside_labels {
            match self
                .owned_create_refusal(table, row, props, owned_parent_ids, &scope.owned_team_ids)
                .await?
            {
                Some(refusal) => refusal,
                None => return Ok(()),
            }
        } else {
            OwnedCreateRefusal::NotOwned
        };
        let names = self.label_names(&scope.granted_label_ids, props).await?;
        let labels = names.join(", ");
        let plural = table.plural_name;
        let owned = scope.is_owned_beside_labels.then_some(refusal);
        Err(DbError::NotAuthorized(match (has_labels, owned) {
            (true, Some(OwnedCreateRefusal::NotAPerson)) => format!(
                "Your access lets you create {plural} only with one of these labels: {labels}, or as their owner, and only a person can own one. Add one of the labels and try again."
            ),
            (true, _) => format!(
                "Your access lets you create {plural} only with one of these labels: {labels}. Add one of them and try again."
            ),
            (false, Some(OwnedCreateRefusal::NotOwned)) => format!(
                "Your access lets you create {plural} only for records with one of these labels: {labels}, or for the {} you or your teams own.",
                owned_through(table.table_name)
                    .map_or("records", |model| parents_plural_name_of(model, row))
            ),
            (false, _) => format!(
                "Your access lets you create {plural} only for records with one of these labels: {labels}."
            ),
        }))
    }

    /// Node's `CreateScopePermission.getOwnedCreateRefusal`: whether a create is one its creator
    /// will own, or why not - on a model whose records have owners of their own, a person creates
    /// one they will own; on one that takes its owners from a parent, each parent it names is one
    /// the caller or one of `team_ids` owns, or one of `owned_parent_ids`. `None` on any other
    /// model, which the Owned scope narrows nothing of.
    async fn owned_create_refusal(
        &self,
        table: &PgTableDescriptor,
        row: &Map<String, Value>,
        props: &InteractionProps,
        owned_parent_ids: &[String],
        team_ids: &[String],
    ) -> Result<Option<OwnedCreateRefusal>, DbError> {
        if OwnerTableRegistry::has_owner_tables(table.table_name) {
            return Ok(props
                .user_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_none()
                .then_some(OwnedCreateRefusal::NotAPerson));
        }
        let Some(model) = owned_through(table.table_name) else {
            return Ok(None);
        };
        let named = model.named_by(row);
        let team_ids: Vec<Uuid> = team_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let is_owned = self
            .are_owned_parents(model, &named, props, (&team_ids, owned_parent_ids))
            .await?;
        Ok((!is_owned).then_some(OwnedCreateRefusal::NotOwned))
    }

    /// The first of a caller's blocks with labels (`CreateScope::labelled_blocks`) that holds for
    /// a record carrying `labels`, for the refusal to name it: its permission, the team that
    /// blocks it and the labels it is blocked for. `None` when none does.
    pub(crate) async fn labelled_block_clause(
        &self,
        blocks: &[UserPermission],
        labels: Option<&HashSet<String>>,
        props: &InteractionProps,
    ) -> Result<Option<String>, DbError> {
        for block in blocks {
            let blocked: Vec<String> = block
                .label_ids
                .iter()
                .map(|label| label.trim().to_lowercase())
                .filter(|label| labels.is_some_and(|labels| labels.contains(label)))
                .collect();
            if blocked.is_empty() {
                continue;
            }
            let names = self.label_names(&blocked, props).await?;
            let title = permission_display_title(&block.permission);
            let teams: Vec<&str> = block.team_name.as_deref().into_iter().collect();
            return Ok(Some(format!(
                "{} for {}",
                block_refusal_clause(title, &teams),
                describe_labels(&names)
            )));
        }
        Ok(None)
    }

    /// Node's `CreateScopePermission.getRecordLabelIds`: the labels the record carries, in lower
    /// case - a model that carries labels by the labels it is created with; one that does not by
    /// those of the labelled records it names (its parents through a list among them, and what a
    /// record without labels that it follows names), read as OneUptime, `pending` by the labels it
    /// is created with - or `None` when it names no labelled record at all.
    pub(crate) async fn record_label_ids(
        &self,
        table: &PgTableDescriptor,
        row: &Map<String, Value>,
        pending: Option<&PendingRecord>,
    ) -> Result<Option<HashSet<String>>, DbError> {
        if let Some(column) = table.access_control_column {
            let labels = row
                .get(column)
                .map(resolve_reference_ids)
                .unwrap_or_default();
            return Ok(Some(
                labels
                    .iter()
                    .map(|label| label.trim().to_lowercase())
                    .collect(),
            ));
        }
        let Some(named) = self.labelled_records_of(table, row).await? else {
            return Ok(None);
        };
        let mut labels = HashSet::new();
        for (kind, mut ids) in named {
            // The record not saved yet carries the labels it is created with.
            let unsaved = pending.filter(|pending| {
                ids.contains(&pending.id)
                    && find_table(pending.table_name).and_then(LabelJoin::of) == Some(kind.clone())
            });
            if let Some(pending) = unsaved {
                ids.retain(|id| *id != pending.id);
                labels.extend(pending.label_ids.iter().map(Uuid::to_string));
            }
            let pairs = self
                .linked_ids(&kind.join_table, &kind.source_fk, &kind.target_fk, &ids)
                .await?;
            labels.extend(pairs.into_iter().map(|(_, label)| label.to_string()));
        }
        Ok(Some(labels))
    }

    /// The labelled records whose labels a row of `table` carries: those it names
    /// ([`labelled_records_named`]), and those that each record without labels it follows names
    /// ([`followed_references`]), read as OneUptime. A record it follows that is not there names
    /// one that carries no label, as a malformed id does.
    async fn labelled_records_of(
        &self,
        table: &PgTableDescriptor,
        row: &Map<String, Value>,
    ) -> Result<Option<Vec<(LabelJoin, Vec<Uuid>)>>, DbError> {
        let mut named = labelled_records_named(table, row);
        let mut to_follow = records_followed(followed_references(table), row);
        while let Some((reference, id)) = to_follow.pop() {
            let record = match Uuid::parse_str(id.trim()) {
                Ok(id) => {
                    let select = LabelColumns::of(reference.table).select(reference.table);
                    self.find_one_by_id(reference.table, id, Some(&select), &unhooked_root())
                        .await?
                }
                Err(_) => None,
            };
            let named_by_it = match &record {
                Some(record) => labelled_records_named(reference.table, record),
                None => Some(Vec::new()),
            };
            if let Some(named_by_it) = named_by_it {
                named.get_or_insert_default().extend(named_by_it);
            }
            if let Some(record) = &record {
                to_follow.extend(records_followed(&reference.through, record));
            }
        }
        Ok(named)
    }

    /// The names of `label_ids` in the request's project, as the project wrote them, in their
    /// order (Node's `DatabaseService.findLabelNames`); a label not found is named by its id.
    pub(crate) async fn label_names(
        &self,
        label_ids: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<String>, DbError> {
        let (Some(labels), Some(project)) = (find_table("Label"), props.normalized_tenant_id())
        else {
            return Ok(label_ids.to_vec());
        };
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": label_ids }),
        );
        query.insert("projectId".to_string(), Value::String(project));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        let limit = u32::try_from(label_ids.len()).unwrap_or(u32::MAX);
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(labels, query, Some(&select), None, 0, limit, &root, false)
            .await?;
        let names: HashMap<String, String> = found
            .rows
            .iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_lowercase();
                let name = row.get("name").and_then(Value::as_str)?;
                (!name.is_empty()).then(|| (id, name.to_string()))
            })
            .collect();
        Ok(label_ids
            .iter()
            .map(|id| {
                names
                    .get(&id.to_lowercase())
                    .cloned()
                    .unwrap_or_else(|| id.clone())
            })
            .collect())
    }
}

/// The labelled records a row of a model without labels of its own names, by the kind of record
/// and where that kind holds its labels (Node's `getLabelledRecordsNamed`) - `None` when it names no
/// record at all. A malformed id names a record, but none that could carry a label.
fn labelled_records_named(
    table: &PgTableDescriptor,
    row: &Map<String, Value>,
) -> Option<Vec<(LabelJoin, Vec<Uuid>)>> {
    let mut named: Vec<(LabelJoin, Vec<Uuid>)> = Vec::new();
    let mut names_a_record = false;
    let mut name = |kinds: &[LabelJoin], id: &str| {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        names_a_record = true;
        let Ok(id) = Uuid::parse_str(id) else {
            return;
        };
        for kind in kinds {
            match named.iter_mut().find(|(of, _)| of == kind) {
                Some((_, ids)) => ids.push(id),
                None => named.push((kind.clone(), vec![id])),
            }
        }
    };
    for reference in labelled_references(table) {
        if let Some(id) = row.get(reference.column).and_then(resolve_reference_id) {
            name(&reference.kinds, &id);
        }
    }
    let list = parent_list_rule(table).and_then(|list| {
        let labels = LabelJoin::of(find_table(&list.parent_table)?)?;
        Some((list.parent_relation, labels))
    });
    if let Some((relation, labels)) = list {
        let parents = row
            .get(&relation)
            .map(resolve_reference_ids)
            .unwrap_or_default();
        for parent in parents {
            name(std::slice::from_ref(&labels), &parent);
        }
    }
    let each_id_once = named.into_iter().map(|(kind, ids)| (kind, each_once(ids)));
    names_a_record.then(|| each_id_once.collect())
}

/// The ids `row` names the records it follows by, each with its reference.
fn records_followed(
    references: &'static [FollowedReference],
    row: &Map<String, Value>,
) -> Vec<(&'static FollowedReference, String)> {
    let named = references.iter().filter_map(|reference| {
        let id = row.get(reference.column).and_then(resolve_reference_id)?;
        (!id.trim().is_empty()).then_some((reference, id))
    });
    named.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::props::{PermissionScope, UserPermission, UserTenantAccessPermission, UserType};
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use serde_json::json;
    use std::sync::Arc;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const USER: &str = "22222222-2222-4222-8222-222222222222";
    const TEAM: &str = "33333333-3333-4333-8333-333333333333";
    const POLICY: &str = "44444444-4444-4444-8444-444444444444";

    fn uuid(id: &str) -> Result<Uuid, uuid::Error> {
        Uuid::parse_str(id)
    }

    /// A row naming a pending policy is let through on a grant scoped to Owned once the policy
    /// is one its creator will own, as Node's `checkCreateScopeOf` passes its `pending` record
    /// as an owned parent; not while it is not, nor where the record pending is not one its
    /// creator will own.
    #[tokio::test]
    async fn a_row_may_name_a_pending_record_its_creator_will_own(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let rules = find_table("OnCallDutyPolicyEscalationRule").ok_or("no such table")?;
        let mut grant = UserPermission::allow("CreateProjectOnCallDutyPolicyEscalationRule")
            .with_scope(PermissionScope::Owned);
        grant.team_id = Some(TEAM.to_string());
        let mut props = InteractionProps::public();
        props.user_type = UserType::User;
        props.user_id = Some(USER.to_string());
        props.tenant_id = Some(PROJECT.to_string());
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![grant],
                is_sso_sign_in_awaited: false,
            },
        );
        let mut row = Map::new();
        row.insert("onCallDutyPolicyId".to_string(), json!(POLICY));
        let mut policy = PendingRecord {
            table_name: "OnCallDutyPolicy",
            id: uuid(POLICY)?,
            label_ids: Vec::new(),
            owned_by_creator: true,
        };

        service
            .check_create_scope_of(rules, &row, &props, Some(&policy))
            .await?;
        let refusal = DbError::NotAuthorized(
            "Your access lets you create Escalation Rules only for the On-Call Policies you or your teams own."
                .to_string(),
        );
        assert_eq!(
            service
                .check_create_scope_of(rules, &row, &props, None)
                .await,
            Err(refusal.clone())
        );
        policy.owned_by_creator = false;
        assert_eq!(
            service
                .check_create_scope_of(rules, &row, &props, Some(&policy))
                .await,
            Err(refusal)
        );
        Ok(())
    }
}
