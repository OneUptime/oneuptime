//! `RbacEngine` query-column, select, sort, create, and update permission checks.

use super::*;

impl RbacEngine {
    /// Validates that every column/relation referenced in `query` is readable by caller
    /// and never filters on secret, hashed, encrypted, or shown-once columns.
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
        )
    }

    pub(super) fn check_query_columns_permission_inner(
        &self,
        table: &PgTableDescriptor,
        query: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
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
                                    self.check_query_columns_permission_inner(
                                        table,
                                        gmap,
                                        props,
                                        held,
                                        is_read_pinned_to_caller,
                                    )?;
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
                                // A link-table relation (`Team.members -> TeamMember`) checks the
                                // link table's read ACL + link columns (`checkLinkTableRelationPermission`);
                                // regular relations check the relation column's own ACL on `table`
                                // (`QueryPermission.ts:595-645, 749-807`).
                                if let Some(link) =
                                    find_link_table_relation(table.table_name, rel_name)
                                {
                                    if let Some(lt) = find_table(link.link_table) {
                                        self.check_link_table_relation_permission(
                                            rel_name, link, lt, props, held,
                                        )?;
                                    }
                                    continue;
                                }
                                if is_excluded_for_read_with_props(rel_name, props) {
                                    continue;
                                }
                                if let Some(rel) = find_relation(table, rel_name) {
                                    let rel_perms = effective_relation_permissions(
                                        table,
                                        rel,
                                        DatabaseRequestType::Read,
                                    );
                                    let rel_wc = column_wildcard_for(
                                        table,
                                        DatabaseRequestType::Read,
                                        &rel_perms,
                                    );
                                    if rel_perms.is_empty()
                                        || held.find_table_wide_block(&rel_perms).is_some()
                                        || !held.is_granted_any(&rel_perms, rel_wc)
                                    {
                                        return Err(self.deny(
                                            props,
                                            column_query_refusal(rel.property_name, &rel_perms),
                                        ));
                                    }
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
                            is_read_pinned_to_caller,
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

    /// Node's `QueryPermission.checkLinkTableRelationPermission`: a `LinkedTo` filter through a
    /// link table (`Team.members -> TeamMember(teamId, userId)`) checks table-level read allow and
    /// block permissions on the link table, rejects link columns kept to owners, and checks both
    /// link columns via `can_read_related_column` (never counting `CurrentUser` alone).
    fn check_link_table_relation_permission(
        &self,
        relation: &str,
        link: LinkTableRelation,
        link_table: &PgTableDescriptor,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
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
    /// has owners at all. So it is held to what listing those tables by the same owners would be
    /// held to: the table's read, no block on it, and the read of the two columns it compares, the
    /// record's key and `userId` or `teamId`. The query compiler keeps it under `owners`, and to
    /// kinds with owners.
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
                if !self.can_read_related_column(owner_table, col, held, props, false) {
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
    ) -> Result<(), DbError> {
        let retired = sanitize_retired_query(target, nested);
        for (inner_key, inner_val) in &retired.query {
            if let Some(col) = find_column(target, inner_key) {
                if let Some(refusal) =
                    kept_columns::kept_to_owners_column_refusal(target, col, props, held)
                {
                    return Err(self.deny(props, refusal));
                }
                if col.secret || col.hashed || col.encrypted || col.shown_once {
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

    pub(super) fn check_single_query_column(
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
        self.check_select_permission_inner(table, select, props, held, false)
    }

    pub(super) fn check_select_permission_inner(
        &self,
        table: &PgTableDescriptor,
        select: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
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
                        is_read_pinned_to_caller,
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

            if !is_read_pinned_to_caller && is_owner_only_column(table.table_name, col.name) {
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
            if inner_val == &Value::Bool(false)
                || inner_val.is_null()
                || is_retired_column(target, inner_key)
            {
                continue;
            }
            if let Some(inner_rel) = find_relation(target, inner_key) {
                return Err(DbError::BadData(format!(
                    "Column {} on {} does not support read on relation query.",
                    inner_rel.property_name, target.singular_name
                )));
            }
            let Some(col) = find_column(target, inner_key) else {
                continue;
            };
            pending_invitee_profiles::assert_may_read_through_relation(target, col.name, props)?;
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
            if is_held_to_its_own_read(col)
                && !self.can_read_related_column(target, col, held, props, is_read_pinned_to_caller)
            {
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

    pub(super) fn compute_default_owner_only_withholding(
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
        if props.is_root
            || props.is_master_admin
            || props.is_multi_tenant_request
            || (table.tenant_column.is_some() && props.normalized_tenant_id().is_none())
        {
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
    pub(super) fn without_unreadable_related_columns(
        &self,
        target: &PgTableDescriptor,
        nested: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
    ) -> Map<String, Value> {
        let mut filtered = Map::new();
        for (key, val) in nested {
            if !pending_invitee_profiles::sees_every_profile(props)
                && pending_invitee_profiles::is_account_date_column(target.table_name, key)
            {
                continue;
            }
            if is_excluded_for_read_with_props(key, props) || is_retired_column(target, key) {
                filtered.insert(key.clone(), val.clone());
                continue;
            }
            if find_relation(target, key).is_some() {
                continue;
            }
            if let Some(col) = find_column(target, key) {
                if !col.can_read_on_relation_query {
                    continue;
                }
                if is_read_by_every_reader_of_relation(col)
                    || (is_held_to_its_own_read(col)
                        && self.can_read_related_column(target, col, held, props, false))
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
        self.check_sort_permission_inner(table, sort, props, held, false)
    }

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
            // A sort through a relation reads the relation itself first (matching Node's
            // `SortValidator.checkSortPermission` and `check_select_permission`), then holds
            // the columns of the related record to their own read.
            if find_column(table, key).is_none() {
                if let Some(rel) = find_relation(table, key) {
                    let rel_perms =
                        effective_relation_permissions(table, rel, DatabaseRequestType::Read);
                    let rel_wc = column_wildcard_for(table, DatabaseRequestType::Read, &rel_perms);
                    if rel_perms.is_empty()
                        || held.find_table_wide_block(&rel_perms).is_some()
                        || !held.is_granted_any(&rel_perms, rel_wc)
                    {
                        return Err(
                            self.deny(props, column_sort_refusal(rel.property_name, &rel_perms))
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
                        )?;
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
    pub(super) fn check_relation_sort_columns(
        &self,
        target: &PgTableDescriptor,
        relation_path: &str,
        fields: &Map<String, Value>,
        props: &InteractionProps,
        held: &HeldPermissions,
        is_read_pinned_to_caller: bool,
    ) -> Result<(), DbError> {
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
                    )?;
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
        Self::assert_credential_can_write(props, DatabaseRequestType::Create)?;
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
    /// rules, settings and shift reminders - the request must name a project, and the caller
    /// must have been let into it: an accepted invitation, its sign-in rules met. A caller who
    /// holds a role in the table's create list holds it as a member already.
    pub(super) fn check_create_in_member_project(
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
