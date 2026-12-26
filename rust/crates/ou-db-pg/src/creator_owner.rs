//! Whoever creates a record of a kind with owners of its own becomes one of its owners (Node's
//! `DatabaseService.autoOwnerOnCreate`, `makeCreatorOwnerOrUndo` and `insertCreatorAsOwner`), so
//! the Owned scope reaches what they made on their next request, and the record's owner
//! notifications, owner conditions and "my records" views count them.
//!
//! - The creator of an operational resource (a monitor, an incident, a status page...) is made its
//!   owner as the create returns, best effort: a failure is logged and the record kept, and an
//!   owner row the create form already wrote for them is no error.
//! - A creator whose permission to create reaches only what they own ([`create_relies_on_ownership`])
//!   is made the owner of any kind with owner rows before anything else happens to the record, and
//!   never left without it: should the owner row not be there, the record is deleted again and the
//!   create fails ([`PgService::make_creator_owner_or_undo`]).
//! - OneUptime's own creates, a master admin's, and those of a caller with no user - an API key, a
//!   probe - make nobody an owner.

use crate::create_scope::create_scope;
use crate::heap_future::boxed;
use crate::hooks::{CreateBy, DeleteBy, FindBy, StepsLeft};
use crate::metadata::{find_table, OwnerTableEntry, OwnerTableRegistry};
use crate::props::{DbError, InteractionProps};
use crate::relation_id;
use crate::service::{PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use uuid::Uuid;

/// What marks the owner row that names the creator of a new record, among what its create carries.
const NAMES_CREATOR: &str = "namesCreatorOfNewRecord";

/// Whether an owner row is the one that makes the creator of a new record its owner: a part of the
/// record's create, where any other row is a change of its owners.
pub fn names_creator_of_new_record(create_by: &CreateBy) -> bool {
    create_by.props.is_root
        && create_by.misc_data_props.get(NAMES_CREATOR) == Some(&Value::Bool(true))
}

/// Whether what this caller creates names them its owner (Node's
/// `OwnedScopePermission.isCreatorMadeOwner`): a person - not OneUptime, a server admin, or a
/// caller with no user, such as an API key or a probe.
pub fn is_creator_made_owner(props: &InteractionProps) -> bool {
    !props.is_root
        && !props.is_master_admin
        && props
            .user_id
            .as_deref()
            .is_some_and(|user| !user.trim().is_empty())
}

/// Whether the caller's permission to create `table` reaches the records they own - only those, or
/// those beside the ones carrying some labels (Node's `DatabaseService.createReliesOnOwnership`):
/// such a create may have gone through because its creator, a person, is to own the record.
pub fn create_relies_on_ownership(table: &PgTableDescriptor, props: &InteractionProps) -> bool {
    if !is_creator_made_owner(props) {
        return false;
    }
    let scope = create_scope(table, props);
    scope.is_owned_only || scope.is_owned_beside_labels
}

/// Whether a create is made its creator's before anything else happens to the record, or undone
/// (Node's `isOwnedByCreatorFirst`): the caller's permission let it through only as one they will
/// own, on a kind with owner rows of its own.
pub(crate) fn is_owned_by_creator_first(
    table: &PgTableDescriptor,
    props: &InteractionProps,
) -> bool {
    create_relies_on_ownership(table, props)
        && OwnerTableRegistry::has_owner_tables(table.table_name)
}

/// The owner row naming the creator of a record: the kind's owner tables, the record, the creator
/// and the project (Node's `getCreatorOwnerRow`). None for a kind with no owner tables or a caller
/// who is not a person; refused for a record with no project.
struct CreatorOwnerRow {
    entry: OwnerTableEntry,
    owner_table: &'static PgTableDescriptor,
    record_id: String,
    user_id: String,
    project_id: String,
}

fn creator_owner_row(
    table: &PgTableDescriptor,
    record_id: Uuid,
    persisted: &PgRow,
    props: &InteractionProps,
) -> Result<CreatorOwnerRow, DbError> {
    let no_row = |why: &str| {
        DbError::BadData(format!(
            "{} {record_id}: no owner row can name its creator ({why}).",
            table.table_name
        ))
    };
    let entry =
        OwnerTableRegistry::get(table.table_name).ok_or_else(|| no_row("no owner tables"))?;
    let owner_table =
        find_table(entry.owner_user_table).ok_or_else(|| no_row("no owner user table"))?;
    let user_id = props
        .user_id
        .clone()
        .filter(|user| !user.trim().is_empty())
        .ok_or_else(|| no_row("no user"))?;
    let project_id = table
        .tenant_column
        .and_then(|column| persisted.get(column))
        .and_then(relation_id::read)
        .or_else(|| props.normalized_tenant_id())
        .ok_or_else(|| no_row("no project"))?;
    Ok(CreatorOwnerRow {
        entry,
        owner_table,
        record_id: record_id.to_string(),
        user_id,
        project_id,
    })
}

impl PgService {
    /// A creator who reaches what they create only as its owner owns it, or it is not created
    /// (Node's `makeCreatorOwnerOrUndo`). Right after the insert, before its hooks, its feed and
    /// its notifications, they are made its owner - not best effort: should the owner row not be
    /// there once the insert returns, the record is deleted again with nothing else done to it,
    /// and the create fails.
    pub(crate) async fn make_creator_owner_or_undo(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        persisted: &PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let failure = match self
            .insert_creator_as_owner(table, record_id, persisted, props)
            .await
        {
            Ok(()) => return Ok(()),
            Err(failure) => failure,
        };
        // An insert that failed after the row was written, or one the unique index refused
        // because the creator owns it already, left them its owner all the same.
        if self
            .is_creator_owner_of(table, record_id, persisted, props)
            .await
        {
            return Ok(());
        }
        tracing::error!(
            table = table.table_name,
            record = %record_id,
            error = %failure,
            "The creator of a record could not be made its owner, which their permission to create it needs; the create is undone."
        );
        let mut undo_as = InteractionProps::root();
        undo_as.ignore_hooks = true;
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(record_id.to_string()));
        let mut undo = DeleteBy::new(query, undo_as);
        undo.limit = 1;
        if let Err(error) = self.hard_delete_by(table, undo).await {
            tracing::error!(
                table = table.table_name,
                record = %record_id,
                error = %error,
                "Undoing the create of a record its creator could not own failed."
            );
        }
        Err(DbError::Failed(format!(
            "This {} was not created: your access lets you create only the {} you own, and you could not be made its owner. Please try again.",
            non_empty_or(table.singular_name, "record"),
            non_empty_or(table.plural_name, "records"),
        )))
    }

    /// The creator of an operational resource, or of a record whose create relied on their owning
    /// it, made one of its owners as the create returns (Node's `autoOwnerOnCreate`), best effort:
    /// a failure is logged, left in `left` unless it was refused, as it would be again, and the
    /// record kept. The create form can name the creator as an owner too, so an owner row already
    /// there is no error.
    pub(crate) async fn auto_owner_on_create(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        persisted: &PgRow,
        props: &InteractionProps,
        left: &StepsLeft,
    ) {
        if !is_creator_made_owner(props) || !OwnerTableRegistry::has_owner_tables(table.table_name)
        {
            return;
        }
        if !table.is_operational_resource && !create_relies_on_ownership(table, props) {
            return;
        }
        let Err(error) = self
            .insert_creator_as_owner(table, record_id, persisted, props)
            .await
        else {
            return;
        };
        let is_taken = matches!(
            error,
            DbError::NameTaken { .. } | DbError::ValueTaken { .. }
        );
        if is_taken
            || self
                .is_creator_owner_of(table, record_id, persisted, props)
                .await
        {
            return;
        }
        tracing::error!(
            table = table.table_name,
            record = %record_id,
            error = %error,
            "Making the creator of a record one of its owners failed; the record is kept."
        );
        left.leave_unless_refused(&error);
    }

    /// The owner row naming the creator of the record, written as OneUptime through the owner
    /// table's own create, its hooks run (Node's `insertCreatorAsOwner`).
    async fn insert_creator_as_owner(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        persisted: &PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let owner = creator_owner_row(table, record_id, persisted, props)?;
        let mut row = PgRow::new();
        row.insert(
            owner.entry.fk_column.to_string(),
            Value::String(owner.record_id),
        );
        row.insert("userId".to_string(), Value::String(owner.user_id));
        row.insert("projectId".to_string(), Value::String(owner.project_id));
        let mut create_by = CreateBy::new(row, InteractionProps::root());
        create_by
            .misc_data_props
            .insert(NAMES_CREATOR.to_string(), Value::Bool(true));
        boxed(|| self.create_with(owner.owner_table, create_by))
            .await
            .map(|_| ())
    }

    /// Whether the creator of the record owns it now, read as OneUptime (Node's
    /// `isCreatorOwnerOf`).
    async fn is_creator_owner_of(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        persisted: &PgRow,
        props: &InteractionProps,
    ) -> bool {
        let Ok(owner) = creator_owner_row(table, record_id, persisted, props) else {
            return false;
        };
        let mut query = Map::new();
        query.insert(
            owner.entry.fk_column.to_string(),
            Value::String(owner.record_id),
        );
        query.insert("userId".to_string(), Value::String(owner.user_id));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let mut find_by = FindBy::new(query, InteractionProps::root());
        find_by.select = Some(select);
        find_by.limit = 1;
        match self.find_with(owner.owner_table, find_by).await {
            Ok(found) => !found.rows.is_empty(),
            Err(error) => {
                tracing::error!(
                    table = owner.entry.owner_user_table,
                    error = %error,
                    "Could not read whether the creator of a record owns it."
                );
                false
            }
        }
    }
}

fn non_empty_or<'a>(name: &'a str, fallback: &'a str) -> &'a str {
    if name.trim().is_empty() {
        fallback
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{PermissionScope, UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "b7000000-0000-4000-8000-000000000001";
    const PERSON: &str = "a7000000-0000-4000-8000-000000000001";

    fn holding(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user(PERSON, Some(PROJECT));
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    #[test]
    fn only_a_person_is_made_the_owner_of_what_they_create() {
        assert!(is_creator_made_owner(&holding(Vec::new())));
        assert!(!is_creator_made_owner(&InteractionProps::root()));
        let mut admin = holding(Vec::new());
        admin.is_master_admin = true;
        assert!(!is_creator_made_owner(&admin));
        let mut api_key = holding(Vec::new());
        api_key.user_id = None;
        api_key.api_key_id = Some("c7000000-0000-4000-8000-000000000001".to_string());
        assert!(!is_creator_made_owner(&api_key));
    }

    #[test]
    fn a_create_relies_on_ownership_only_when_every_grant_to_make_it_is_scoped_to_owned(
    ) -> Result<(), String> {
        let monitors = find_table("Monitor").ok_or("no Monitor table")?;
        let owned = holding(vec![
            UserPermission::allow("CreateProjectMonitor").with_scope(PermissionScope::Owned)
        ]);
        assert!(create_relies_on_ownership(monitors, &owned));
        assert!(is_owned_by_creator_first(monitors, &owned));
        let whole = holding(vec![UserPermission::allow("CreateProjectMonitor")]);
        assert!(!create_relies_on_ownership(monitors, &whole));
        assert!(!is_owned_by_creator_first(monitors, &whole));
        let both = holding(vec![
            UserPermission::allow("CreateProjectMonitor").with_scope(PermissionScope::Owned),
            UserPermission::allow("CreateProjectMonitor"),
        ]);
        assert!(!create_relies_on_ownership(monitors, &both));
        let mut owned_admin = owned.clone();
        owned_admin.is_master_admin = true;
        assert!(!create_relies_on_ownership(monitors, &owned_admin));
        Ok(())
    }
}
