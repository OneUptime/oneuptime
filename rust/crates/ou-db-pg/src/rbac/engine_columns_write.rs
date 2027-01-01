//! `RbacEngine` query-column, select, sort, create, and update permission checks.

use super::*;
use crate::query::where_clause::{MAX_FILTER_RELATION_DEPTH, NESTED_FILTER_GROUPS};

/// The columns of `table` that a hook masks as they are read (`ModelHooks::on_find_success`): a
/// probe's last check without the credentials in it, a workspace's settings without its old keys.
pub fn columns_masked_when_read(table: &str) -> &'static [&'static str] {
    match table {
        "MonitorProbe" => &["lastMonitoringLog"],
        "WorkspaceProjectAuthToken" => &["miscData"],
        _ => &[],
    }
}

/// Whether nobody sorts by the column or compares it in a filter, whoever reads it: a secret, a
/// value stored encrypted or hashed, whose stored form says nothing of what it holds, or one that
/// is masked when it is read, of which a filter would say what the mask hides.
pub(crate) fn is_protected(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    let is_secret = col.secret || col.hashed || col.encrypted || col.shown_once;
    is_secret || columns_masked_when_read(table.table_name).contains(&col.name)
}

/// Whether a column holds a one-way secret hash, salt, or unencrypted server-only token that no
/// API caller (not even a server administrator or the Master API Key) may ever select; only
/// internal server (`is_root`) queries may read it.
///
/// Encrypted credentials (`col.encrypted`) and admin-only configuration tables (whose own table
/// read ACL is empty, such as `EnterpriseLicense`) stay readable by master admins unless the
/// column is a one-way hash, shown-once secret, salt, or an explicit server-only token.
pub(crate) fn is_never_selectable_by_api(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> bool {
    if !col.read_permissions().is_empty() {
        return false;
    }
    if col.is_kept_as_a_hash()
        || col.shown_once
        || matches!(col.name, "passwordSalt" | "masterPasswordSalt")
        || matches!(
            (table.table_name, col.name),
            ("UserTotpAuth", "twoFactorSecret" | "twoFactorOtpUrl")
        )
    {
        return true;
    }
    if col.encrypted || !col.secret {
        return false;
    }
    !table.read_permissions().is_empty()
        || matches!(
            (table.table_name, col.name),
            ("EmailVerificationToken", "token")
                | ("EnterpriseLicenseAccessLink", "tokenHash")
                | ("InstanceTokenSigningKey", "signingKey")
                | ("McpOAuthClient", "clientSecretHash")
                | ("McpOAuthToken", "tokenHash")
        )
}

/// Columns that no non-root caller may filter on in any way (not even `IsNull` / `NotNull`).
fn is_unfilterable_secret_column(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    is_never_selectable_by_api(table, col)
        || (table.table_name == "UserTotpAuth" && col.name == "twoFactorOtpUrl")
}

/// Why a credential that may only read does not get `column` of `table`, if it does not: the column
/// is kept secret, and only those who may change the record read it, as they do a workflow's
/// webhook key. Whoever has such a key can do more than read. A secret that plain readers read is
/// theirs with any credential.
pub fn kept_from_read_only_refusal(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
) -> Option<String> {
    let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
    let changers = RbacEngine::table_permissions(table, DatabaseRequestType::Update);
    let is_kept = column.is_kept_secret()
        && !readers.is_empty()
        && readers.iter().all(|reader| changers.contains(reader));
    is_kept.then(|| {
        format!(
            "A credential that may only read does not get \"{}\" of {}, because whoever has it can do more than read. Connect the AI client again and allow read and write access, or use an API key that may make changes.",
            column.name, table.plural_name
        )
    })
}

/// [`kept_from_read_only_refusal`], for the credential `props` are of.
fn kept_from_credential(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
) -> Option<String> {
    (props.is_read_only_credential && !props.is_root)
        .then(|| kept_from_read_only_refusal(table, column))
        .flatten()
}

/// Removes columns that no API caller may ever select (`is_never_selectable_by_api`) from a
/// privileged (`is_master_admin`, non-root) `readableColumnsOnly` select map, including inside
/// nested relation selects.
fn strip_never_selectable_columns(
    table: &PgTableDescriptor,
    select: &Map<String, Value>,
) -> Map<String, Value> {
    let mut kept = Map::new();
    for (key, val) in select {
        if let Some(col) = find_column(table, key) {
            if is_never_selectable_by_api(table, col) {
                continue;
            }
            kept.insert(key.clone(), val.clone());
            continue;
        }
        let related = find_relation(table, key).and_then(target_table_of);
        let val = match (related, val.as_object()) {
            (Some(target), Some(nested)) => {
                Value::Object(strip_never_selectable_columns(target, nested))
            }
            _ => val.clone(),
        };
        kept.insert(key.clone(), val);
    }
    kept
}

/// Whether `filter` asks only whether a column is filled in, which whoever reads the column may
/// ask of a protected one too: a status page's webhook subscribers are listed by it.
fn asks_whether_filled_in(filter: &Value) -> bool {
    let kind = filter.get("_type").and_then(Value::as_str);
    matches!(kind, Some("IsNull" | "NotNull"))
}

/// Whether the filter `value` by `key` of `table` asks only of columns no record has any more,
/// itself or behind the relations it follows: it compares nothing, and nobody is asked for a
/// permission.
fn is_of_retired_columns(table: &PgTableDescriptor, key: &str, value: &Value) -> bool {
    if is_retired_column(table, key) {
        return true;
    }
    let related = find_relation(table, key).and_then(target_table_of);
    let Some((related, filter)) = related.zip(value.as_object()) else {
        return false;
    };
    !filter.contains_key("_type")
        && filter
            .iter()
            .all(|(key, value)| is_of_retired_columns(related, key, value))
}

/// Refusal of a filter that follows more relations than one may, at `relation`.
fn too_many_relations(relation: &str) -> DbError {
    DbError::BadData(format!(
        "Filter relation nesting cannot exceed {MAX_FILTER_RELATION_DEPTH} levels (at '{relation}')."
    ))
}

/// A column, or a list of related records, that an update writes and its caller may write on fewer
/// of the records than they may change.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FieldWrittenOnFewer {
    pub(crate) name: &'static str,
    /// What a refusal calls it.
    pub(crate) title: &'static str,
    /// The permissions to write it.
    pub(crate) permissions: Vec<&'static str>,
    /// What holds an update to the records those reach.
    pub(crate) reach: Vec<ScopePredicate>,
}

/// Columns OneUptime fills in whose value a create leaves out whoever sends it
/// (`COMPUTED_COLUMNS_REPLACED_ON_CREATE`): clients send a project's id with every create, and
/// what is sent for the others was always said to be replaced.
const LEFT_OUT_WHOEVER_SENDS_THEM: &[(&str, &str)] = &[
    ("File", "projectId"),
    ("Form", "shareKey"),
    ("LlmProvider", "hasAdditionalParams"),
    ("PacketCapture", "name"),
];

/// Node's `checkComputedColumnsSentOnCreate`: refuses a create's value for a column OneUptime
/// fills in that its caller may neither set nor read - a salt, a token, when a code ends. No
/// record they could read holds one, so they made it up. One they may read is left out, as a
/// record read and sent back whole carries it.
fn check_server_set_value(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    held: &HeldPermissions,
) -> Result<(), DbError> {
    let name = (table.table_name, column.name);
    if !column.computed
        || column.name == "_id"
        || column.server_owned == Some("always")
        || SYSTEM_SERVER_OWNED_COLUMNS.contains(&column.name)
        || LEFT_OUT_WHOEVER_SENDS_THEM.contains(&name)
        || is_replaced_on_create(table.table_name, column)
    {
        return Ok(());
    }
    let create = DatabaseRequestType::Create;
    let writers = effective_column_permissions(table, column, create);
    let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
    if held.is_granted_any(&writers, column_wildcard_for(table, create, &writers))
        || held.reads_column(table, &readers)
    {
        return Ok(());
    }
    Err(DbError::BadData(column_write_refusal(
        create.verb(),
        column.name,
        table.singular_name,
        &writers,
    )))
}

/// Refusal when an update gives a value to a column OneUptime alone writes
/// (`ColumnsOnlyOneUptimeWrites`).
fn server_owned_refusal(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> DbError {
    DbError::BadData(column_write_refusal(
        DatabaseRequestType::Update.verb(),
        column.name,
        table.singular_name,
        &[],
    ))
}

/// The columns an update takes from nobody but OneUptime, a master admin included: a record is
/// deleted by deleting it, which a hook may refuse or ask a confirmation for, and OneUptime counts
/// its versions.
const COLUMNS_NO_EDIT_SETS: [&str; 2] = ["deletedAt", "version"];

fn refuse_columns_no_edit_sets(
    table: &PgTableDescriptor,
    data: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    COLUMNS_NO_EDIT_SETS
        .into_iter()
        .filter(|name| data.contains_key(*name))
        .find_map(|name| find_column(table, name))
        .map_or(Ok(()), |column| Err(server_owned_refusal(table, column)))
}

impl RbacEngine {
    /// Holds the filters of `query` to what the caller may read, as
    /// [`Self::check_query_columns_permission_inner`] does, with the query itself saying whether
    /// it is held to the caller's own rows.
    #[cfg(any(test, feature = "testkit"))]
    pub fn check_query_columns_permission(
        &self,
        table: &PgTableDescriptor,
        query: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let is_read_pinned_to_caller = is_held_to_caller(table, query, props);
        self.check_query_columns_permission_inner(
            table,
            query,
            props,
            held,
            is_read_pinned_to_caller,
            false,
        )
    }

    /// Node's `QueryPermission.checkQueryPermission`: a filter reads the column it compares as
    /// surely as a select does, one guess at a time. So each column and relation `query` filters
    /// by is one the caller may read - a person's own contact details only in the caller's own
    /// rows, which is asked first - and never a secret, hashed, encrypted or shown-once column. A
    /// filter that names columns inside itself is held as a filter on each of them. Groups hold
    /// no groups (`is_in_a_group`): what a body nests deeper is refused here, and not followed.
    pub(super) fn check_query_columns_permission_inner(
        &self,
        table: &PgTableDescriptor,
        query: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
        is_in_a_group: bool,
    ) -> Result<(), DbError> {
        if !is_read_pinned_to_caller {
            check_owner_only_filter(table, query)?;
        }
        let check_filter_on = |name: &str, is_compared: bool| {
            self.check_filter_on(
                table,
                name,
                is_compared,
                props,
                held,
                is_read_pinned_to_caller,
            )
        };
        for (key, val) in query {
            if is_of_retired_columns(table, key, val) {
                continue;
            }
            let composite = val
                .as_object()
                .and_then(|filter| Some((filter.get("_type")?.as_str()?, filter)));
            match composite {
                Some(("MultiSearch", filter)) => {
                    let fields = filter.get("fields").and_then(Value::as_array);
                    for field in fields.into_iter().flatten().filter_map(Value::as_str) {
                        check_filter_on(field, true)?;
                    }
                }
                Some(("FilterGroups", _)) if is_in_a_group => {
                    return Err(DbError::BadData(NESTED_FILTER_GROUPS.to_string()));
                }
                Some(("FilterGroups", filter)) => {
                    let groups = filter.get("groups").and_then(Value::as_array);
                    for group in groups.into_iter().flatten().filter_map(Value::as_object) {
                        self.check_query_columns_permission_inner(
                            table,
                            group,
                            props,
                            held,
                            is_read_pinned_to_caller,
                            true,
                        )?;
                    }
                }
                Some(("OwnedBy", _)) => self.check_owned_by_filter(table, val, props, held)?,
                Some(("LinkedTo", filter)) => {
                    // The records linked to some records are found through each relation named:
                    // by the relation's own read, never by the read of the records it links to.
                    let relations = filter.get("relations").and_then(Value::as_object);
                    for relation in relations.into_iter().flat_map(Map::keys) {
                        match find_link_table_relation(table.table_name, relation) {
                            Some(link) => self.check_link_table_relation_permission(
                                relation, link, props, held,
                            )?,
                            None => check_filter_on(relation, true)?,
                        }
                    }
                }
                _ => {
                    check_filter_on(key, !asks_whether_filled_in(val))?;
                    let related = find_relation(table, key).and_then(target_table_of);
                    if let (Some(target), Some(nested), None) =
                        (related, val.as_object(), composite)
                    {
                        self.check_relation_filter_columns(
                            table,
                            key,
                            target,
                            nested,
                            props,
                            held,
                            is_read_pinned_to_caller,
                            1,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Holds a filter on the column or relation `name` to the caller's read of it: a relation by
    /// its own read, a person's own contact details only in the caller's own rows. A value that is
    /// secret, or stored encrypted or hashed, `is_compared` by nobody. What is neither a column
    /// nor a relation is left to the compiler, which refuses it.
    fn check_filter_on(
        &self,
        table: &PgTableDescriptor,
        name: &str,
        is_compared: bool,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
    ) -> Result<(), DbError> {
        if let Some(rel) = find_relation(table, name) {
            let perms = effective_relation_permissions(table, rel, DatabaseRequestType::Read);
            if !held.reads_column(table, &perms) {
                return Err(self.deny(props, column_query_refusal(rel.property_name, &perms)));
            }
            return Ok(());
        }
        let Some(col) = find_column(table, name) else {
            return Ok(());
        };
        if is_excluded_for_read_with_props(col.name, props) {
            return Ok(());
        }
        let perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
        if !held.reads_column(table, &perms) {
            return Err(self.deny(props, column_query_refusal(col.name, &perms)));
        }
        if !is_read_pinned_to_caller && is_owner_only_column(table.table_name, col.name) {
            return Err(owner_only_refusal(col.name, table));
        }
        if is_unfilterable_secret_column(table, col) || (is_compared && is_protected(table, col)) {
            return Err(self.deny(
                props,
                format!(
                    "Cannot query protected column '{}' on {}.",
                    col.name, table.singular_name
                ),
            ));
        }
        Ok(())
    }

    /// Node's `QueryPermission.checkLinkTableRelationPermission`: a `LinkedTo` filter through a
    /// link table (`Team.members -> TeamMember(teamId, userId)`) checks table-level read allow and
    /// block permissions on the link table, rejects link columns kept to owners, and checks both
    /// link columns via `can_read_related_column` (never counting `CurrentUser` alone).
    fn check_link_table_relation_permission(
        &self,
        relation: &str,
        link: LinkTableRelation,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        // Every link table is in the schema.
        let Some(link_table) = find_table(link.link_table) else {
            return Ok(());
        };
        self.check_table_permission(link_table, props, DatabaseRequestType::Read, held)?;
        for col_name in [link.record_column, link.linked_column] {
            let Some(col) = find_column(link_table, col_name) else {
                continue;
            };
            if let Some(refusal) =
                kept_columns::kept_to_owners_column_refusal(link_table, col, props, held)
            {
                return Err(self.deny(props, refusal));
            }
            if !self.can_read_related_column(link_table, col, held, props, false) {
                let why = self.none_read_reason_sentence(link_table, held);
                let perms = Self::related_column_filter_permissions(link_table, col);
                return Err(self.deny(
                    props,
                    relation_query_refusal(
                        col.name,
                        link_table.singular_name,
                        relation,
                        &perms,
                        why.as_deref(),
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Node's `QueryPermission.checkOwnedByPermission`: a filter by owners reads the owner tables:
    /// the people's when it names people (by id or as `me`), the teams' when it names teams (by
    /// id or as `myTeams`, even for somebody in no team), and both when it asks whether a record
    /// has owners at all. So it is held to the read of those tables, whose readers all read the two
    /// columns it compares, the record's key and `userId` or `teamId`. The query compiler keeps it
    /// under `owners`, and to kinds with owners.
    pub(super) fn check_owned_by_filter(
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
            tables_read.push(entry.owner_user_table);
        }
        if reads_every_owner || names("myTeams", "teamIds") {
            tables_read.push(entry.owner_team_table);
        }
        for owner_table in tables_read {
            // Every table the registry names is in the schema.
            let Some(owner_table) = find_table(owner_table) else {
                continue;
            };
            self.check_table_permission(owner_table, props, DatabaseRequestType::Read, held)?;
        }
        Ok(())
    }

    /// Node's `QueryPermission.checkRelationFilterPermission`: validates filter keys inside a
    /// nested relation predicate (`{ rel: { innerKey: ... } }`) using `RelationReadersUtil`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_relation_filter_columns(
        &self,
        _outer: &PgTableDescriptor,
        relation_name: &str,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
        depth: usize,
    ) -> Result<(), DbError> {
        if depth > MAX_FILTER_RELATION_DEPTH {
            return Err(too_many_relations(relation_name));
        }
        for (inner_key, inner_val) in nested {
            if is_of_retired_columns(target, inner_key, inner_val) {
                continue;
            }
            if let Some(col) = find_column(target, inner_key) {
                if let Some(refusal) =
                    kept_columns::kept_to_owners_column_refusal(target, col, props, held)
                {
                    return Err(self.deny(props, refusal));
                }
                if is_unfilterable_secret_column(target, col)
                    || (is_protected(target, col) && !asks_whether_filled_in(inner_val))
                {
                    return Err(self.deny(
                        props,
                        format!(
                            "Cannot query protected column '{}' on {}.",
                            col.name, target.singular_name
                        ),
                    ));
                }
                pending_invitee_profiles::assert_may_read_through_relation(
                    target, col.name, props,
                )?;
                if is_excluded_for_read_with_props(col.name, props) {
                    continue;
                }
                if is_read_by_every_reader_of_relation(col) {
                    continue;
                }
                if !self.can_read_related_column(target, col, held, props, is_read_pinned_to_caller)
                {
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
                if let Some(refusal) =
                    kept_columns::kept_to_owners_relation_refusal(target, inner_rel, props, held)
                {
                    return Err(self.deny(props, refusal));
                }
                if !self.can_read_related_relation(
                    target,
                    inner_rel,
                    held,
                    props,
                    is_read_pinned_to_caller,
                ) {
                    let why = self.none_read_reason_sentence(target, held);
                    let perms = Self::related_relation_filter_permissions(target, inner_rel);
                    return Err(self.deny(
                        props,
                        relation_query_refusal(
                            inner_rel.property_name,
                            target.singular_name,
                            relation_name,
                            &perms,
                            why.as_deref(),
                        ),
                    ));
                }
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
                            is_read_pinned_to_caller,
                            depth + 1,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Why `held` may read none of `target`'s records (`RelationReadersUtil.getWhyNoneIsRead`
    /// formatted via `ColumnRefusalMessage.getNoneReadSentence`).
    pub(super) fn none_read_reason_sentence(
        &self,
        target: &PgTableDescriptor,
        held: &HeldPermissions,
    ) -> Option<String> {
        let target_read = target.read_permissions();
        if let Some(clause) = held.block_clause(target_read) {
            return Some(format!("{clause}."));
        }
        if let Some(parent_rule) = parent_access_rule(target) {
            if let Some(parent) = find_table(&parent_rule.parent_table) {
                let parent_read = parent.read_permissions();
                if let Some(clause) = held.block_clause(parent_read) {
                    return Some(format!("{clause}."));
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

    /// Resolves the permissions counted when reading, filtering, or ordering by a column or
    /// relation of `target` through a relation (`RelationReadersUtil.canReadRelatedColumn` /
    /// `PendingInviteeProfiles.getPermissionsNotCountedThroughRelation`).
    fn related_read_permissions(
        target: &PgTableDescriptor,
        mut perms: Vec<&'static str>,
        has_declared_access_control: bool,
        is_read_pinned_to_caller: bool,
    ) -> Vec<&'static str> {
        if perms.is_empty() && !has_declared_access_control {
            perms = target.read_permissions().to_vec();
        }
        if target.table_name == pending_invitee_profiles::USER_TABLE_NAME
            || (current_user_column(target.table_name).is_some() && !is_read_pinned_to_caller)
        {
            perms.retain(|&p| p != "CurrentUser");
        }
        perms
    }

    /// Evaluates whether `held` may read a column or traverse a relation on `target` through a
    /// relation using its effective read permission list.
    fn can_read_related_permissions(
        &self,
        target: &PgTableDescriptor,
        perms: Vec<&'static str>,
        has_declared_access_control: bool,
        held: &HeldPermissions,
        props: &InteractionProps,
        is_read_pinned_to_caller: bool,
    ) -> bool {
        if crate::named_records::is_withheld_from_workflow(target, props) {
            return false;
        }
        if self.none_read_reason_sentence(target, held).is_some() {
            return false;
        }
        let mut table_perms: Vec<&'static str> = target.read_permissions().to_vec();
        if target.table_name == pending_invitee_profiles::USER_TABLE_NAME
            || (current_user_column(target.table_name).is_some() && !is_read_pinned_to_caller)
        {
            table_perms.retain(|&p| p != "CurrentUser");
        }
        let read_perms = Self::related_read_permissions(
            target,
            perms,
            has_declared_access_control,
            is_read_pinned_to_caller,
        );
        if read_perms.is_empty() {
            return false;
        }
        let wc = if table_perms.is_empty()
            || !table_perms.iter().all(|perm| read_perms.contains(perm))
        {
            None
        } else {
            operational_wildcard_for(target, DatabaseRequestType::Read)
        };
        held.find_table_wide_block(&read_perms).is_none() && held.is_granted_any(&read_perms, wc)
    }

    /// Permissions counted when reading or filtering a column of `target` through a relation
    /// (`RelationReadersUtil.canReadRelatedColumn` / `PendingInviteeProfiles`).
    pub(super) fn related_column_filter_permissions(
        target: &PgTableDescriptor,
        col: &PgColumnDescriptor,
    ) -> Vec<&'static str> {
        Self::related_read_permissions(
            target,
            effective_column_permissions(target, col, DatabaseRequestType::Read),
            col.has_declared_access_control(),
            false,
        )
    }

    /// Permissions counted when traversing a nested relation on `target` in a filter or sort.
    fn related_relation_filter_permissions(
        target: &PgTableDescriptor,
        rel: &PgRelationDescriptor,
    ) -> Vec<&'static str> {
        Self::related_read_permissions(
            target,
            effective_relation_permissions(target, rel, DatabaseRequestType::Read),
            rel.has_declared_access_control(),
            false,
        )
    }

    /// Node's `QueryPermission.mayReadRelatedColumnByItsOwnRead`: whether `held` may read `col` of
    /// `target` through a relation by its own read list.
    pub(super) fn can_read_related_column(
        &self,
        target: &PgTableDescriptor,
        col: &PgColumnDescriptor,
        held: &HeldPermissions,
        props: &InteractionProps,
        is_read_pinned_to_caller: bool,
    ) -> bool {
        self.can_read_related_permissions(
            target,
            effective_column_permissions(target, col, DatabaseRequestType::Read),
            col.has_declared_access_control(),
            held,
            props,
            is_read_pinned_to_caller,
        )
    }

    /// Whether `held` may read the records of `target` that a relation reaches, and so `col`, a
    /// time or the version every record has (Node's `RelationReadersUtil.canReadRelatedColumn`).
    fn can_read_related_record(
        &self,
        target: &PgTableDescriptor,
        col: &PgColumnDescriptor,
        held: &HeldPermissions,
    ) -> bool {
        let readers = effective_column_permissions(target, col, DatabaseRequestType::Read);
        self.none_read_reason_sentence(target, held).is_none()
            && held.reads_column(target, &readers)
    }

    /// Whether `held` may traverse `rel` on `target` in a nested filter or sort.
    fn can_read_related_relation(
        &self,
        target: &PgTableDescriptor,
        rel: &PgRelationDescriptor,
        held: &HeldPermissions,
        props: &InteractionProps,
        is_read_pinned_to_caller: bool,
    ) -> bool {
        self.can_read_related_permissions(
            target,
            effective_relation_permissions(target, rel, DatabaseRequestType::Read),
            rel.has_declared_access_control(),
            held,
            props,
            is_read_pinned_to_caller,
        )
    }

    /// Holds `select` to what the caller may read, as [`Self::check_select_permission_inner`]
    /// does, for a read nothing says is held to the caller's own rows.
    #[cfg(any(test, feature = "testkit"))]
    pub fn check_select_permission(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<ColumnWithholdingPlan, DbError> {
        self.check_select_permission_inner(table, select, props, held, false)
    }

    /// Node's checks of a select, in its order: each column and relation is one the caller may read
    /// (`SelectPermission.checkSelectPermission`), a person's own contact details only in a read
    /// held to the caller's own rows (`OwnerOnlyColumnPermission.checkSelectPermission`), and what
    /// a relation reads of the records it names (`QueryPermission.checkRelationQueryPermission`).
    /// Answers which columns are left out of which rows: those the caller reads on some of the
    /// records only. A name the table does not have is left to the compiler, which refuses it.
    pub(super) fn check_select_permission_inner(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
    ) -> Result<ColumnWithholdingPlan, DbError> {
        let mut plan = ColumnWithholdingPlan::default();
        let selected: Vec<(&String, &Value)> = select
            .iter()
            .filter(|(key, val)| is_selected(val) && !is_retired_column(table, key))
            .collect();

        for (key, _) in &selected {
            if let Some(rel) = find_relation(table, key) {
                let perms = effective_relation_permissions(table, rel, DatabaseRequestType::Read);
                if !held.reads_column(table, &perms) {
                    return Err(self.deny(props, column_select_refusal(rel.property_name, &perms)));
                }
                plan.hold_relation_to_readers(table, rel, props, held);
                continue;
            }
            let Some(col) = find_column(table, key) else {
                continue;
            };
            if is_excluded_for_read_with_props(col.name, props) {
                continue;
            }
            let perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
            if !held.reads_column(table, &perms) {
                return Err(self.deny(props, column_select_refusal(col.name, &perms)));
            }
            if let Some(refusal) = kept_from_credential(table, col, props) {
                return Err(self.deny(props, refusal));
            }
            plan.hold_to_readers(table, col, props, held);
        }

        if !is_read_pinned_to_caller {
            check_owner_only_names(table, selected.iter().map(|(key, _)| key.as_str()))?;
        }

        for (key, val) in selected {
            let related = find_relation(table, key).and_then(target_table_of);
            if let (Some(target), Some(nested)) = (related, val.as_object()) {
                self.check_relation_select_columns(
                    table,
                    key,
                    target,
                    nested,
                    props,
                    held,
                    is_read_pinned_to_caller,
                )?;
            }
        }
        Ok(plan)
    }

    /// Node's `QueryPermission.checkRelationQueryPermission` (#13919), for each column `nested`
    /// reads of the records `relation_name` names:
    /// - nothing of the records those name in turn, nor the ids of them: a relation is followed
    ///   once, and what the caller may see further is asked of nobody;
    /// - a person's own contact details only in a read held to the caller's own rows: the related
    ///   rows are whichever ones that read drags in;
    /// - no column that is not marked as read through a relation (`can_read_on_relation_query`),
    ///   but the times and the version every record has, for who may read the related record;
    /// - a column held to its own read (`relation_readers`) only by who may read it on the related
    ///   record; any other marked one by every reader of the relation.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_relation_select_columns(
        &self,
        outer: &PgTableDescriptor,
        relation_name: &str,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
    ) -> Result<(), DbError> {
        for (inner_key, inner_val) in nested {
            if is_retired_column(target, inner_key) {
                continue;
            }
            if inner_val.is_object() || inner_val.is_array() {
                return Err(DbError::BadData(
                    "You cannot query deep relations. Querying deep relations is not supported."
                        .to_string(),
                ));
            }
            if !is_selected(inner_val) {
                continue;
            }
            let not_read_through_a_relation = || {
                DbError::BadData(format!(
                    "Column {inner_key} on {} does not support read on relation query.",
                    target.singular_name
                ))
            };
            let Some(col) = find_column(target, inner_key) else {
                return Err(match find_relation(target, inner_key) {
                    Some(_) => not_read_through_a_relation(),
                    None => DbError::BadData(format!(
                        "Column {inner_key} not found on {}",
                        target.singular_name
                    )),
                });
            };
            if !is_read_pinned_to_caller && is_owner_only_column(target.table_name, col.name) {
                return Err(owner_only_relation_refusal(
                    col.name,
                    target,
                    relation_name,
                    outer,
                ));
            }
            pending_invitee_profiles::assert_may_read_through_relation(target, col.name, props)?;
            if let Some(refusal) = kept_from_credential(target, col, props) {
                return Err(self.deny(props, refusal));
            }
            let is_readable = if is_held_to_its_own_read(col) {
                self.can_read_related_column(target, col, held, props, is_read_pinned_to_caller)
            } else if col.can_read_on_relation_query {
                true
            } else if is_excluded_for_read_with_props(col.name, props) {
                self.can_read_related_record(target, col, held)
            } else {
                return Err(not_read_through_a_relation());
            };
            if !is_readable {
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

    /// The select without the columns and relations the caller may not read, for a read that asks
    /// for what its caller may read rather than a refusal at the first column it may not (Node's
    /// `SelectPermission.withoutUnreadableColumns`, `readableColumnsOnly` on the API). A name the
    /// table does not have is kept, and refused as before.
    ///
    /// Only for a read in one project, which is checked there with the permissions `props` hold.
    /// OneUptime's own reads and a server admin's are never checked, and a read across projects is
    /// checked in each project with that project's permissions: either select is left whole.
    pub fn without_unreadable_columns(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Map<String, Value> {
        let project = props.normalized_tenant_id();
        if props.is_root {
            return select.clone();
        }
        if props.is_master_admin {
            return strip_never_selectable_columns(table, select);
        }
        if props.is_multi_tenant_request || project.is_none() {
            return select.clone();
        }
        let held = Self::held_permissions_for(props, project.as_deref());
        let read = DatabaseRequestType::Read;
        let mut readable = Map::new();
        for (key, val) in select {
            let relation = find_relation(table, key);
            let readers = match (relation, find_column(table, key)) {
                (Some(rel), _) => effective_relation_permissions(table, rel, read),
                (None, Some(col)) if !is_excluded_for_read_with_props(key, props) => {
                    if kept_from_credential(table, col, props).is_some() {
                        continue;
                    }
                    effective_column_permissions(table, col, read)
                }
                _ => {
                    readable.insert(key.clone(), val.clone());
                    continue;
                }
            };
            if !held.reads_column(table, &readers) {
                continue;
            }
            let related = relation.and_then(target_table_of);
            let val = match (related, val.as_object()) {
                (Some(target), Some(nested)) => Value::Object(
                    self.without_unreadable_related_columns(target, nested, props, &held),
                ),
                _ => val.clone(),
            };
            readable.insert(key.clone(), val);
        }
        readable
    }

    /// Strips nested relation select fields that cannot be read through a relation (#13919): a
    /// relation of the related record's among them. A name the related table does not have is
    /// kept, and refused.
    pub(super) fn without_unreadable_related_columns(
        &self,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Map<String, Value> {
        let hides_account_dates = !pending_invitee_profiles::sees_every_profile(props);
        let is_readable = |key: &str| {
            if hides_account_dates
                && pending_invitee_profiles::is_account_date_column(target.table_name, key)
            {
                return false;
            }
            let Some(col) = find_column(target, key) else {
                return find_relation(target, key).is_none();
            };
            if kept_from_credential(target, col, props).is_some() {
                return false;
            }
            if is_held_to_its_own_read(col) {
                return self.can_read_related_column(target, col, held, props, false);
            }
            col.can_read_on_relation_query
                || (is_excluded_for_read_with_props(key, props)
                    && self.can_read_related_record(target, col, held))
        };
        nested
            .iter()
            .filter(|(key, _)| is_readable(key))
            .map(|(key, val)| (key.clone(), val.clone()))
            .collect()
    }

    /// Holds `sort` to what the caller may read, as [`Self::check_sort_permission_inner`] does, for
    /// a read nothing says is held to the caller's own rows.
    #[cfg(any(test, feature = "testkit"))]
    pub fn check_sort_permission(
        &self,
        table: &PgTableDescriptor,
        sort: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        self.check_sort_permission_inner(table, sort, props, held, false)
    }

    /// Node's `SortValidator.checkSortPermission`: where a record falls in an order says what it
    /// holds, so a list is sorted only by what the caller may read - a person's own contact
    /// details only in a read held to the caller's own rows - and through a relation by the
    /// relation's own read first, as a select of it, then by the related record's columns. Never
    /// by a value that is secret, or stored encrypted or hashed.
    pub(super) fn check_sort_permission_inner(
        &self,
        table: &PgTableDescriptor,
        sort: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
    ) -> Result<(), DbError> {
        crate::record_privacy::check_relation_sort(table, sort, props)?;
        for (key, order) in sort {
            if is_retired_column(table, key) {
                continue;
            }
            let Some(col) = find_column(table, key) else {
                if let Some(rel) = find_relation(table, key) {
                    let perms =
                        effective_relation_permissions(table, rel, DatabaseRequestType::Read);
                    if !held.reads_column(table, &perms) {
                        return Err(
                            self.deny(props, column_sort_refusal(rel.property_name, &perms))
                        );
                    }
                    if let (Some(target), Some(fields), "many-to-one") =
                        (target_table_of(rel), order.as_object(), rel.relation_type)
                    {
                        self.check_relation_sort_columns(
                            target,
                            key,
                            fields,
                            props,
                            held,
                            is_read_pinned_to_caller,
                            1,
                        )?;
                    }
                }
                continue;
            };
            if is_excluded_for_read_with_props(key, props) {
                continue;
            }
            let perms = effective_column_permissions(table, col, DatabaseRequestType::Read);
            if !held.reads_column(table, &perms) {
                return Err(self.deny(props, column_sort_refusal(col.name, &perms)));
            }
            if !is_read_pinned_to_caller && is_owner_only_column(table.table_name, col.name) {
                return Err(owner_only_sort_refusal(col.name, None));
            }
            if is_protected(table, col) {
                return Err(self.deny(
                    props,
                    format!(
                        "Cannot sort by protected column '{}' on {}.",
                        col.name, table.singular_name
                    ),
                ));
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_relation_sort_columns(
        &self,
        target: &PgTableDescriptor,
        relation_path: &str,
        fields: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
        depth: usize,
    ) -> Result<(), DbError> {
        if depth > crate::query::MAX_SORT_RELATION_DEPTH {
            return Err(DbError::BadData(format!(
                "Sort relation nesting cannot exceed {} levels (at \"{relation_path}\").",
                crate::query::MAX_SORT_RELATION_DEPTH
            )));
        }
        for (field, order) in fields {
            if is_retired_column(target, field) {
                continue;
            }
            if let Some(rel) = find_relation(target, field) {
                if !self.can_read_related_relation(
                    target,
                    rel,
                    held,
                    props,
                    is_read_pinned_to_caller,
                ) {
                    let why = self.none_read_reason_sentence(target, held);
                    let perms = Self::related_relation_filter_permissions(target, rel);
                    return Err(self.deny(
                        props,
                        relation_sort_refusal(
                            rel.property_name,
                            target.singular_name,
                            relation_path,
                            &perms,
                            why.as_deref(),
                        ),
                    ));
                }
                if let (Some(inner), Some(deeper), "many-to-one") =
                    (target_table_of(rel), order.as_object(), rel.relation_type)
                {
                    let path = format!("{relation_path}.{field}");
                    self.check_relation_sort_columns(
                        inner,
                        &path,
                        deeper,
                        props,
                        held,
                        is_read_pinned_to_caller,
                        depth + 1,
                    )?;
                }
                continue;
            }
            let Some(col) = find_column(target, field) else {
                continue;
            };
            if !is_read_pinned_to_caller && is_owner_only_column(target.table_name, col.name) {
                return Err(owner_only_sort_refusal(
                    col.name,
                    Some((target, relation_path)),
                ));
            }
            if is_protected(target, col) {
                return Err(self.deny(
                    props,
                    format!(
                        "Cannot sort by protected column '{}' on {}.",
                        col.name, target.singular_name
                    ),
                ));
            }
            pending_invitee_profiles::assert_may_read_through_relation(target, col.name, props)?;
            if is_excluded_for_read_with_props(col.name, props)
                || is_read_by_every_reader_of_relation(col)
            {
                continue;
            }
            if !self.can_read_related_column(target, col, held, props, is_read_pinned_to_caller) {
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
        self.check_create_permission_with_column_billing(
            table,
            raw_data,
            props,
            initial_fields_left_out,
            true,
        )
    }

    /// Runs [`Self::check_create_permission`], optionally deferring per-column
    /// `@ColumnBillingAccessControl` checks so `PgService::create_pipeline` can run them
    /// against the new project's resolved plan after `ProjectHooks::on_before_create`
    /// (`#21240`, matching Node's `ProjectService.getNewProjectProps` + `ColumnPermission`).
    pub(crate) fn check_create_permission_with_column_billing(
        &self,
        table: &PgTableDescriptor,
        raw_data: &Map<String, Value>,
        props: &InteractionProps,
        initial_fields_left_out: Vec<String>,
        check_column_billing: bool,
    ) -> Result<RbacCreateResult, DbError> {
        Self::assert_credential_can_write(props, DatabaseRequestType::Create)?;
        self.check_edition_permissions(table, props, DatabaseRequestType::Create, Some(raw_data))?;

        let mut fields_left_out = initial_fields_left_out;
        let mut data = Map::new();

        if props.is_root {
            data = raw_data.clone();
            stamp_tenant_on_create(table, &mut data, props);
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
            Self::check_create_in_member_project(table, raw_data, props, &held)?;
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
                // A server admin sets a column of OneUptime's, but not who did something.
                let is_left_out = is_server_owned_on_create(col)
                    && (!props.is_master_admin || is_decided_by_server(col.name));
                if is_left_out {
                    if !props.is_master_admin {
                        check_server_set_value(table, col, &held)?;
                    }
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
                    if check_column_billing {
                        self.check_column_billing_permission(
                            table,
                            col,
                            val,
                            props,
                            DatabaseRequestType::Create,
                        )?;
                    }
                }
                data.insert(key.clone(), val.clone());
            } else if let Some(rel) = find_relation(table, key) {
                if !props.is_master_admin {
                    Self::check_list_write(table, rel, DatabaseRequestType::Create, &held)?;
                }
                data.insert(key.clone(), val.clone());
            }
            // Any other field is one the record does not have. It is left out, so that a script
            // that sends more than OneUptime knows still gets its incident (Node's `_fromJSON`).
        }

        if !props.is_master_admin {
            Self::keep_create_to_current_user(table, props, &held, &mut data)?;
        }

        match (project_column(table), &tenant_id) {
            (Some(_), Some(tenant_id)) => {
                validate_uuid(tenant_id)?;
                stamp_tenant_on_create(table, &mut data, props);
            }
            (Some(_), None)
                if !props.is_master_admin
                    && !table.allow_user_query_without_tenant
                    && !table.create_permissions().contains(&"Public") =>
            {
                return Err(self.deny(
                    props,
                    format!(
                        "A tenant/project ID is required to create {}.",
                        table.singular_name
                    ),
                ));
            }
            _ => {}
        }

        Ok(RbacCreateResult {
            data,
            fields_left_out,
        })
    }

    /// Checks `@ColumnBillingAccessControl` for every non-server-owned column present in
    /// `data` that a caller may set on `Create`, using `props` (`#21240`).
    ///
    /// Called by `PgService::create_pipeline` after `on_before_create` when a new `Project`
    /// resolves its own plan into `create_by.props.current_plan` (or whenever a hook changes
    /// `current_plan`), matching Node's `ProjectService.getNewProjectProps` + `ColumnPermission`.
    pub(crate) fn check_create_column_billing_permissions(
        &self,
        table: &PgTableDescriptor,
        data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        for (key, val) in data {
            let Some(col) = find_column(table, key) else {
                continue;
            };
            if is_server_owned_on_create(col) || is_replaced_on_create(table.table_name, col) {
                continue;
            }
            let perms = effective_column_permissions(table, col, DatabaseRequestType::Create);
            if perms.is_empty() {
                continue;
            }
            self.check_column_billing_permission(
                table,
                col,
                val,
                props,
                DatabaseRequestType::Create,
            )?;
        }
        Ok(())
    }

    /// Whether an update may change `lists` entry by entry (`addToList`, `removeFromList`):
    /// each, as if the update sent it whole.
    pub fn check_list_changes<'a>(
        &self,
        table: &PgTableDescriptor,
        lists: impl Iterator<Item = &'a str>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        Self::assert_credential_can_write(props, DatabaseRequestType::Update)?;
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
    pub(super) fn check_list_write(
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
    /// rules, settings and shift reminders - the request must name a project, the row no other
    /// one, and the caller must have been let into it: an accepted invitation, its sign-in rules
    /// met. A caller who holds a role in the table's create list holds it as a member already,
    /// and the project their row names gives way to the request's (`stamp_tenant_on_create`).
    pub(super) fn check_create_in_member_project(
        table: &PgTableDescriptor,
        data: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let Some(project_column) = project_column(table).filter(|_| {
            Self::is_granted_only_as_current_user(table, DatabaseRequestType::Create, held)
        }) else {
            return Ok(());
        };
        if props.user_id.is_none() {
            return Err(DbError::NotAuthorized(format!(
                "A user session is required to create {}.",
                table.singular_name
            )));
        }
        let Some(project) = props.normalized_tenant_id() else {
            return Err(DbError::BadData(PROJECT_REQUIRED_MESSAGE.to_string()));
        };
        let named = data.get(project_column).and_then(relation_id::read);
        if named.is_some_and(|named| !named.trim().eq_ignore_ascii_case(&project)) {
            return Err(DbError::BadData(PROJECT_MISMATCH_MESSAGE.to_string()));
        }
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
    pub(super) fn keep_create_to_current_user(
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
            return refuse_columns_no_edit_sets(table, raw_data, props);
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
                    return Err(server_owned_refusal(table, col));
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

    /// What `written` names of `table` that the caller may write on fewer of its records than they
    /// may change: whoever edits every runner, and is a Runbook Admin of one label, sets the keys
    /// of the runners that carry it. Each goes by the grants and the blocks of its own update
    /// permissions, as the table's records go by the table's. What the caller may write on no
    /// record is refused as such, and left out.
    pub(crate) fn fields_written_on_fewer_records(
        table: &PgTableDescriptor,
        written: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Vec<FieldWrittenOnFewer> {
        if props.is_root || props.is_master_admin {
            return Vec::new();
        }
        let op = DatabaseRequestType::Update;
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        let of_the_table = Self::own_record_scope_predicates(table, props, op, &held);
        let reach_of = |name: &String| {
            let (name, title, permissions) = if let Some(column) = find_column(table, name) {
                let permissions = effective_column_permissions(table, column, op);
                (column.name, column.title, permissions)
            } else {
                let list = find_relation(table, name)
                    .filter(|relation| relation.relation_type == "many-to-many")?;
                let permissions = effective_relation_permissions(table, list, op);
                (list.property_name, list.title, permissions)
            };
            let wildcard = column_wildcard_for(table, op, &permissions);
            if !held.is_granted_any(&permissions, wildcard) {
                return None;
            }
            let by = (permissions.as_slice(), wildcard);
            let mut reach = Self::record_scope_predicates_by(table, props, op, &held, by);
            reach.retain(|condition| !of_the_table.contains(condition));
            (!reach.is_empty()).then_some(FieldWrittenOnFewer {
                name,
                title: title.unwrap_or(name),
                permissions,
                reach,
            })
        };
        written.keys().filter_map(reach_of).collect()
    }

    /// Evaluates `UpdatePermission`:
    /// - Enforces `EditionPermissions` even for master admins (with SCIM tighten-only exception)
    /// - Refuses `ColumnsOnlyOneUptimeWrites` & computed columns with `400 BadData` (unlike Create!)
    /// - Checks Read-for-Write, column `update_permissions()`, `@OwnerOnlyColumn`, and record scope
    /// - Keeps to the records on which the caller may write all of `raw_data`
    ///   ([`Self::fields_written_on_fewer_records`])
    pub fn check_update_permission(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<RbacUpdateResult, DbError> {
        let mut checked = self.check_update_columns(table, raw_query, raw_data, props)?;
        for field in Self::fields_written_on_fewer_records(table, raw_data, props) {
            for branch in &mut checked.branches {
                branch.scope_predicates.extend(field.reach.iter().cloned());
            }
        }
        Ok(checked)
    }

    /// [`Self::check_update_permission`], of the records the table's permissions reach: for an
    /// update that hooks have added columns to, which is held beside it to the records its caller
    /// may write what they sent on.
    pub(crate) fn check_update_columns(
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
            refuse_columns_no_edit_sets(table, raw_data, props)?;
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
                    return Err(server_owned_refusal(table, col));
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
                    return Err(DbError::BadData(column_write_refusal(
                        DatabaseRequestType::Update.verb(),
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

    pub(super) fn check_owner_only_write(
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

    /// Enforces secret/hash read, filter, and sort guards for non-root privileged callers
    /// (`is_master_admin`, including the Master API Key). Even administrators and the Master API
    /// Key may never select one-way secret/password hashes or server-only tokens whose `read` ACL
    /// is empty, nor filter or sort by protected secret/hashed/encrypted/shown-once columns.
    pub(super) fn check_privileged_read_guards(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.check_privileged_query_columns(table, raw_query, props, (false, 0))?;
        if let Some(select) = raw_select {
            self.check_privileged_select_columns(table, select, props)?;
        }
        if let Some(sort) = raw_sort {
            self.check_privileged_sort_columns(table, sort, props)?;
        }
        Ok(())
    }

    /// Holds the filters of `query` to the columns anybody may compare: of a whole query, of one
    /// group of it, or of the record `depth` relations away.
    fn check_privileged_query_columns(
        &self,
        table: &PgTableDescriptor,
        query: &Map<String, Value>,
        props: &InteractionProps,
        (is_in_a_group, depth): (bool, usize),
    ) -> Result<(), DbError> {
        for (key, val) in query {
            if is_of_retired_columns(table, key, val) {
                continue;
            }
            let composite = val
                .as_object()
                .and_then(|filter| Some((filter.get("_type")?.as_str()?, filter)));
            match composite {
                Some(("MultiSearch", filter)) => {
                    let fields = filter.get("fields").and_then(Value::as_array);
                    for field in fields.into_iter().flatten().filter_map(Value::as_str) {
                        self.check_privileged_filter_column(table, field, true, props)?;
                    }
                }
                Some(("FilterGroups", _)) if is_in_a_group || depth > 0 => {
                    return Err(DbError::BadData(NESTED_FILTER_GROUPS.to_string()));
                }
                Some(("FilterGroups", filter)) => {
                    let groups = filter.get("groups").and_then(Value::as_array);
                    for group in groups.into_iter().flatten().filter_map(Value::as_object) {
                        self.check_privileged_query_columns(table, group, props, (true, depth))?;
                    }
                }
                Some(("OwnedBy", _)) => {}
                Some(("LinkedTo", filter)) => {
                    let relations = filter.get("relations").and_then(Value::as_object);
                    for relation in relations.into_iter().flat_map(Map::keys) {
                        if find_link_table_relation(table.table_name, relation).is_none() {
                            self.check_privileged_filter_column(table, relation, true, props)?;
                        }
                    }
                }
                _ => {
                    self.check_privileged_filter_column(
                        table,
                        key,
                        !asks_whether_filled_in(val),
                        props,
                    )?;
                    let related = find_relation(table, key).and_then(target_table_of);
                    let Some(target) = related.filter(|_| composite.is_none()) else {
                        continue;
                    };
                    let filters = match val {
                        Value::Array(filters) => filters.as_slice(),
                        one => std::slice::from_ref(one),
                    };
                    for filter in filters.iter().filter_map(Value::as_object) {
                        if depth >= MAX_FILTER_RELATION_DEPTH {
                            return Err(too_many_relations(key));
                        }
                        let place = (is_in_a_group, depth + 1);
                        self.check_privileged_query_columns(target, filter, props, place)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn check_privileged_filter_column(
        &self,
        table: &PgTableDescriptor,
        name: &str,
        is_compared: bool,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let Some(col) = find_column(table, name) else {
            return Ok(());
        };
        if is_never_selectable_by_api(table, col) {
            return Err(self.deny(props, column_query_refusal(col.name, &[])));
        }
        if is_unfilterable_secret_column(table, col) || (is_compared && is_protected(table, col)) {
            return Err(self.deny(
                props,
                format!(
                    "Cannot query protected column '{}' on {}.",
                    col.name, table.singular_name
                ),
            ));
        }
        Ok(())
    }

    fn check_privileged_select_columns(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        for (key, val) in select {
            if !is_selected(val) || is_retired_column(table, key) {
                continue;
            }
            if let Some(col) = find_column(table, key) {
                if is_never_selectable_by_api(table, col) {
                    return Err(self.deny(props, column_select_refusal(col.name, &[])));
                }
            } else if let Some(target) = find_relation(table, key).and_then(target_table_of) {
                if let Some(nested) = val.as_object() {
                    self.check_privileged_select_columns(target, nested, props)?;
                }
            }
        }
        Ok(())
    }

    fn check_privileged_sort_columns(
        &self,
        table: &PgTableDescriptor,
        sort: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        for (key, order) in sort {
            if is_retired_column(table, key) {
                continue;
            }
            if let Some(col) = find_column(table, key) {
                if is_never_selectable_by_api(table, col) {
                    return Err(self.deny(props, column_sort_refusal(col.name, &[])));
                }
                if is_protected(table, col) {
                    return Err(self.deny(
                        props,
                        format!(
                            "Cannot sort by protected column '{}' on {}.",
                            col.name, table.singular_name
                        ),
                    ));
                }
            } else if let Some(rel) = find_relation(table, key) {
                if let (Some(target), Some(nested), "many-to-one") =
                    (target_table_of(rel), order.as_object(), rel.relation_type)
                {
                    self.check_privileged_sort_columns(target, nested, props)?;
                }
            }
        }
        Ok(())
    }
}

/// Returns `true` when an update payload only disables/turns off a resource (allowed below plan after downgrade).
pub(super) fn is_disable_only_update(update_data: Option<&Map<String, Value>>) -> bool {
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
pub(super) fn is_plan_gated_column_default(col: &PgColumnDescriptor, val: &Value) -> bool {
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
