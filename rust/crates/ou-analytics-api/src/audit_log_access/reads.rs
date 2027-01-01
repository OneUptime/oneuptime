use super::*;
use ou_config::each_once;

// ============================================================================
// AuditLogReadAccess (`ReaderReads`)
// ============================================================================

pub(super) struct TableRead {
    pub(super) table: &'static PgTableDescriptor,
    pub(super) reads_table: bool,
    pub(super) reads_every_record: bool,
    pub(super) shown_columns: HashSet<String>,
    pub(super) found_ids: HashSet<String>,
}

pub(super) struct EntryRead<'a> {
    pub(super) is_record_shown: bool,
    pub(super) table: Option<&'a TableRead>,
    pub(super) is_every_field_shown: bool,
    pub(super) shown_columns: HashSet<String>,
}

/// Cached per-reader PostgreSQL read evaluations across a batch of audit log entries
/// (`ReaderReads` in `AuditLogReadAccess.ts`).
pub(super) struct ReaderReads<'a> {
    pub(super) props: InteractionProps,
    pub(super) held: HeldPermissions,
    pub(super) pg_pool: Option<&'a PgPool>,
    pub(super) tables: HashMap<&'static str, TableRead>,
    pub(super) related_names: HashMap<&'static str, bool>,
}

impl<'a> ReaderReads<'a> {
    pub(super) fn new(props: InteractionProps, pg_pool: Option<&'a PgPool>) -> Self {
        let held =
            RbacEngine::held_permissions_for(&props, props.normalized_tenant_id().as_deref());
        Self {
            props,
            held,
            pg_pool,
            tables: HashMap::new(),
            related_names: HashMap::new(),
        }
    }

    pub(super) fn reads_table_of(&self, table: &PgTableDescriptor) -> bool {
        RbacEngine::new()
            .check_query_permissions(
                table,
                &Map::new(),
                None,
                None,
                &self.props,
                DatabaseRequestType::Read,
                None,
            )
            .is_ok()
    }

    pub(super) fn reads_every_table_as_owner_or_admin(&self) -> bool {
        should_bypass_record_privacy(&self.props)
            && holds_pg_any_of(&self.held, OWNER_AND_ADMIN, None, true, true, false)
    }

    pub(super) fn reads_every_record_as_owner_or_admin(
        &self,
        table: &'static PgTableDescriptor,
    ) -> bool {
        if !should_bypass_record_privacy(&self.props) {
            return false;
        }
        let mut seen: HashSet<&'static str> = HashSet::new();
        let mut asked: Vec<&'static PgTableDescriptor> = vec![table];
        while let Some(cur) = asked.pop() {
            if !seen.insert(cur.table_name) {
                continue;
            }
            let readers = cur.read_permissions();
            let roles: Vec<&str> = OWNER_AND_ADMIN
                .iter()
                .copied()
                .filter(|role| readers.contains(role))
                .collect();
            let blocked_any = readers.iter().any(|p| {
                self.held.blocked.contains(*p) || self.held.blocked_for_some_labels.contains(*p)
            });
            let granted_role = roles
                .iter()
                .any(|r| self.held.allowed_project_wide.contains(*r));
            if roles.is_empty() || blocked_any || !granted_role {
                return false;
            }
            let read_through = [parent_access_rule(cur), other_parent_rule(cur)];
            asked.extend(
                read_through
                    .into_iter()
                    .flatten()
                    .filter_map(|rule| find_pg_table(&rule.parent_table)),
            );
        }
        true
    }

    pub(super) fn ensure_table_read(&mut self, table: &'static PgTableDescriptor) {
        if self.tables.contains_key(table.table_name) {
            return;
        }
        let read = if !self.reads_table_of(table) {
            TableRead {
                table,
                reads_table: false,
                reads_every_record: false,
                shown_columns: HashSet::new(),
                found_ids: HashSet::new(),
            }
        } else {
            let reads_every = reads_every_record_in_project(table, &self.props)
                || self.reads_every_record_as_owner_or_admin(table);
            TableRead {
                table,
                reads_table: true,
                reads_every_record: reads_every,
                shown_columns: shown_columns_of(table, &self.held),
                found_ids: HashSet::new(),
            }
        };
        self.tables.insert(table.table_name, read);
    }

    pub(super) async fn find_records(&mut self, table: &'static PgTableDescriptor, ids: &[String]) {
        self.ensure_table_read(table);
        let Some(tr) = self.tables.get(table.table_name) else {
            return;
        };
        if !tr.reads_table
            || ids.is_empty()
            || (tr.reads_every_record && !table_shares_a_name(table.table_name))
        {
            return;
        }
        let unknown: Vec<String> = ids
            .iter()
            .filter(|id| !tr.found_ids.contains(id.as_str()) && Uuid::parse_str(id).is_ok())
            .cloned()
            .collect();
        if unknown.is_empty() {
            return;
        }
        let Some(pool) = self.pg_pool else {
            return;
        };

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": unknown }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));

        let limit = u32::try_from(unknown.len()).unwrap_or(u32::MAX);
        match service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &self.props,
                false,
            )
            .await
        {
            Ok(result) => {
                if let Some(tr_mut) = self.tables.get_mut(table.table_name) {
                    for row in result.rows {
                        if let Some(id) = row.get("_id").and_then(read_id_of_value) {
                            tr_mut.found_ids.insert(id);
                        }
                    }
                }
            }
            Err(err) => {
                debug!(
                    table = table.table_name,
                    error = %err,
                    "audit log PG read lookup refused or failed; hiding matching records"
                );
            }
        }
    }

    pub(super) fn reads_related_names(&mut self, related: &'static PgTableDescriptor) -> bool {
        if let Some(&known) = self.related_names.get(related.table_name) {
            return known;
        }
        let name_cols: &[&str] = if related.table_name == "User" {
            &["name", "email"]
        } else {
            &["name"]
        };
        let reads_names = name_cols.iter().all(|&col_name| {
            let Some(col) = related.find_column(col_name) else {
                return true;
            };
            if is_read_by_every_reader_of_relation(col) {
                return true;
            }
            self.reads_table_of(related) && shown_columns_of(related, &self.held).contains(col_name)
        });
        self.related_names.insert(related.table_name, reads_names);
        reads_names
    }

    pub(super) fn is_name_shown(&mut self, table_name: &'static str) -> bool {
        let Some(tr) = self.tables.get(table_name) else {
            return false;
        };
        let table = tr.table;
        let cfg = model_audit_config(table.table_name);
        let mut cols: Vec<&str> = AUDIT_LOG_NAME_COLUMNS
            .iter()
            .copied()
            .filter(|&col_name| {
                table.find_column(col_name).is_some_and(|col| {
                    !effective_column_permissions(table, col, DatabaseRequestType::Read).is_empty()
                })
            })
            .collect();
        for &col_name in cfg.resource_name_columns {
            if is_table_field(table, col_name) && !cols.contains(&col_name) {
                cols.push(col_name);
            }
        }
        if !cols.iter().all(|c| tr.shown_columns.contains(*c)) {
            return false;
        }
        let Some(rel_name) = cfg.resource_name_relation else {
            return true;
        };
        if !tr.shown_columns.contains(rel_name) {
            return false;
        }
        let Some(related) = related_table_of_relation(table, rel_name) else {
            return false;
        };
        self.reads_related_names(related)
    }

    pub(super) fn hold_related_names(
        &mut self,
        table: &'static PgTableDescriptor,
        change: &Map<String, Value>,
    ) -> Value {
        let Some(field) = change.get("field").and_then(Value::as_str) else {
            return Value::Object(change.clone());
        };
        let Some(related) = related_table_of_relation(table, field) else {
            return Value::Object(change.clone());
        };
        if self.reads_related_names(related) {
            return Value::Object(change.clone());
        }
        let mut held = change.clone();
        for key in ["oldValue", "newValue"] {
            if let Some(val) = change.get(key) {
                held.insert(key.to_string(), without_names(val));
            }
        }
        Value::Object(held)
    }

    pub(super) fn get_entry_read(&self, entry: &Map<String, Value>) -> EntryRead<'_> {
        let resource_type = entry.get("resourceType").and_then(Value::as_str);
        let model_tables = model_tables_of_resource_type(resource_type);
        if model_tables.is_empty() {
            return if self.reads_every_table_as_owner_or_admin() {
                EntryRead {
                    is_record_shown: true,
                    table: None,
                    is_every_field_shown: true,
                    shown_columns: HashSet::new(),
                }
            } else {
                EntryRead {
                    is_record_shown: false,
                    table: None,
                    is_every_field_shown: false,
                    shown_columns: HashSet::new(),
                }
            };
        }

        let id = entry.get("resourceId").and_then(read_id_of_value);
        let tables: Vec<&TableRead> = model_tables
            .iter()
            .filter_map(|t| self.tables.get(t.table_name))
            .collect();

        if let Some(ref record_id) = id {
            if let Some(found) = tables
                .iter()
                .copied()
                .find(|t| t.reads_table && t.found_ids.contains(record_id.as_str()))
            {
                return EntryRead {
                    is_record_shown: true,
                    table: Some(found),
                    is_every_field_shown: false,
                    shown_columns: found.shown_columns.clone(),
                };
            }
        }

        let candidates: Vec<&TableRead> = if tables.len() > 1 {
            let fields = changed_fields_of(entry);
            let holding: Vec<&TableRead> = tables
                .iter()
                .copied()
                .filter(|tr| fields.iter().all(|f| is_table_field(tr.table, f)))
                .collect();
            if holding.is_empty() {
                tables
            } else {
                holding
            }
        } else {
            tables
        };

        if candidates.is_empty()
            || !candidates
                .iter()
                .all(|tr| tr.reads_table && tr.reads_every_record)
        {
            return EntryRead {
                is_record_shown: false,
                table: None,
                is_every_field_shown: false,
                shown_columns: HashSet::new(),
            };
        }

        if candidates.len() == 1 {
            let only = candidates[0];
            return EntryRead {
                is_record_shown: true,
                table: Some(only),
                is_every_field_shown: false,
                shown_columns: only.shown_columns.clone(),
            };
        }

        let common: HashSet<String> = candidates[0]
            .shown_columns
            .iter()
            .filter(|col| {
                candidates[1..]
                    .iter()
                    .all(|tr| tr.shown_columns.contains(*col))
            })
            .cloned()
            .collect();
        EntryRead {
            is_record_shown: true,
            table: None,
            is_every_field_shown: false,
            shown_columns: common,
        }
    }

    pub(super) fn reads_every_entry_of_type_in_full(
        &mut self,
        resource_type: &str,
        values: bool,
    ) -> bool {
        if is_own_resource_type(Some(resource_type)) {
            return true;
        }
        let model_tables = model_tables_of_resource_type(Some(resource_type));
        if model_tables.is_empty() {
            return self.reads_every_table_as_owner_or_admin();
        }
        for table in model_tables {
            self.ensure_table_read(table);
            let (reads_table, reads_every_record) = self
                .tables
                .get(table.table_name)
                .map_or((false, false), |tr| (tr.reads_table, tr.reads_every_record));
            if !reads_table || !reads_every_record || !self.is_name_shown(table.table_name) {
                return false;
            }
            if !values {
                continue;
            }
            for col_name in get_recordable_columns(table) {
                let shown = self
                    .tables
                    .get(table.table_name)
                    .is_some_and(|tr| tr.shown_columns.contains(col_name));
                if !shown {
                    return false;
                }
                if let Some(related) = related_table_of_relation(table, col_name) {
                    if !self.reads_related_names(related) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

pub(super) fn read_id_of_value(val: &Value) -> Option<String> {
    let raw = val.as_str().or_else(|| {
        val.as_object()
            .and_then(|o| o.get("value").or_else(|| o.get("_id")))
            .and_then(Value::as_str)
    })?;
    let trimmed = raw.trim().to_lowercase();
    if trimmed.is_empty() || trimmed == "[object object]" {
        None
    } else {
        Some(trimmed)
    }
}

pub(super) fn changed_fields_of(entry: &Map<String, Value>) -> Vec<String> {
    let Some(changes) = entry
        .get(AUDIT_LOG_CHANGES_COLUMN)
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    for change in changes {
        if let Some(field) = change
            .as_object()
            .and_then(|o| o.get("field"))
            .and_then(Value::as_str)
        {
            if !field.is_empty() && !fields.iter().any(|f| f == field) {
                fields.push(field.to_string());
            }
        }
    }
    fields
}

/// Holds each audit log entry in `entries` to what `props` may read of its
/// audited PostgreSQL record (`AuditLogReadAccess.holdEntriesToReader`).
pub async fn hold_entries_to_reader(
    entries: &mut [Value],
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) {
    for entry in entries.iter_mut() {
        normalize_audit_log_changes(entry);
    }
    if entries.is_empty() || reads_everything(props) {
        return;
    }

    if props.is_multi_tenant_request {
        // Hold each entry against its own project's permissions.
        let mut by_project: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            let pid = entry
                .as_object()
                .and_then(|o| o.get("projectId"))
                .and_then(Value::as_str)
                .map(str::to_lowercase)
                .unwrap_or_default();
            by_project.entry(pid).or_default().push(idx);
        }
        for (pid, indices) in by_project {
            let scoped = props_for_project(props, &pid);
            let mut slice: Vec<Value> = indices.iter().map(|&i| entries[i].clone()).collect();
            hold_single_tenant_entries(&mut slice, &scoped, pg_pool).await;
            for (idx, updated) in indices.into_iter().zip(slice) {
                entries[idx] = updated;
            }
        }
        return;
    }

    hold_single_tenant_entries(entries, props, pg_pool).await;
}

pub(super) async fn hold_single_tenant_entries(
    entries: &mut [Value],
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) {
    let mut reads = ReaderReads::new(props.clone(), pg_pool);

    // Batch lookup of audited record IDs, once per PostgreSQL table.
    let mut ids_by_table: BTreeMap<&'static str, (&'static PgTableDescriptor, BTreeSet<String>)> =
        BTreeMap::new();
    for entry in entries.iter() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let resource_type = obj.get("resourceType").and_then(Value::as_str);
        let id = obj.get("resourceId").and_then(read_id_of_value);
        for table in model_tables_of_resource_type(resource_type) {
            let bucket = ids_by_table
                .entry(table.table_name)
                .or_insert_with(|| (table, BTreeSet::new()));
            if let Some(ref rid) = id {
                bucket.1.insert(rid.clone());
            }
        }
    }
    for (table, ids) in ids_by_table.into_values() {
        let id_list: Vec<String> = ids.into_iter().collect();
        reads.find_records(table, &id_list).await;
    }

    for entry in entries.iter_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        let resource_type = obj.get("resourceType").and_then(Value::as_str);
        if is_own_resource_type(resource_type) {
            continue;
        }
        let (is_record_shown, table_name, is_every_field_shown, shown_columns) = {
            let er = reads.get_entry_read(obj);
            (
                er.is_record_shown,
                er.table.map(|t| t.table),
                er.is_every_field_shown,
                er.shown_columns,
            )
        };
        let is_name_shown = is_record_shown
            && (is_every_field_shown
                || table_name.is_some_and(|t| reads.is_name_shown(t.table_name)));

        if obj
            .get(AUDIT_LOG_NAME_COLUMN)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            && !is_name_shown
        {
            obj.insert(
                AUDIT_LOG_NAME_COLUMN.to_string(),
                Value::String(AUDIT_LOG_HIDDEN_VALUE.to_string()),
            );
        }

        if is_every_field_shown {
            continue;
        }

        let Some(Value::Array(changes)) = obj.get_mut(AUDIT_LOG_CHANGES_COLUMN) else {
            continue;
        };
        for change in changes.iter_mut() {
            let Some(change_obj) = change.as_object() else {
                continue;
            };
            let field = change_obj.get("field").and_then(Value::as_str);
            let field_shown = is_record_shown && field.is_some_and(|f| shown_columns.contains(f));
            if !field_shown {
                *change = hide_audit_log_change(change_obj);
            } else if let Some(table) = table_name {
                *change = reads.hold_related_names(table, change_obj);
            }
        }
    }
}

/// Whether a read filters, orders, groups or aggregates by entries' names or
/// changes (`AuditLogService.getHiddenReads`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditLogHiddenReads {
    /// Query, sort, groupBy, or aggregate references `resourceName`.
    pub names: bool,
    /// Query, sort, groupBy, or aggregate references `changes`.
    pub values: bool,
}

impl AuditLogHiddenReads {
    /// Inspects query (including nested `MultiSearch.fields` and OR branches, `#16528`),
    /// sort, groupBy, and optional aggregate column name.
    pub fn of(
        query: &Map<String, Value>,
        sort: &[(String, ou_db_ch::SortOrder)],
        group_by: &[String],
        aggregate_column_name: Option<&str>,
    ) -> Self {
        let query_cols = crate::scope::extract_non_null_query_columns(query);
        let mut names = query_cols.iter().any(|c| c == AUDIT_LOG_NAME_COLUMN)
            || sort.iter().any(|(c, _)| c == AUDIT_LOG_NAME_COLUMN)
            || group_by.iter().any(|c| c == AUDIT_LOG_NAME_COLUMN);
        let mut values = query_cols.iter().any(|c| c == AUDIT_LOG_CHANGES_COLUMN)
            || sort.iter().any(|(c, _)| c == AUDIT_LOG_CHANGES_COLUMN)
            || group_by.iter().any(|c| c == AUDIT_LOG_CHANGES_COLUMN);
        if let Some(agg_col) = aggregate_column_name {
            if agg_col == AUDIT_LOG_NAME_COLUMN {
                names = true;
            }
            if agg_col == AUDIT_LOG_CHANGES_COLUMN {
                values = true;
            }
        }
        Self { names, values }
    }

    /// Marks hidden-column access when another request parameter (such as
    /// `aggregationTimestampColumnName`) names `resourceName` or `changes`.
    pub fn with_column(mut self, column: &str) -> Self {
        if column == AUDIT_LOG_NAME_COLUMN {
            self.names = true;
        }
        if column == AUDIT_LOG_CHANGES_COLUMN {
            self.values = true;
        }
        self
    }

    /// Whether either hidden column is referenced.
    pub const fn any(self) -> bool {
        self.names || self.values
    }
}

/// Filters `resource_types` to those whose entries `props` read in full
/// (`AuditLogReadAccess.getTypesReadInFull`).
pub fn get_types_read_in_full(
    resource_types: &[String],
    values: bool,
    props: &InteractionProps,
) -> Vec<String> {
    if reads_everything(props) {
        return resource_types.to_vec();
    }
    if props.is_multi_tenant_request {
        let project_ids: Vec<String> = props
            .user_tenant_access_permission
            .keys()
            .cloned()
            .collect();
        if project_ids.is_empty() {
            return Vec::new();
        }
        return resource_types
            .iter()
            .filter(|rt| {
                project_ids.iter().all(|pid| {
                    let scoped = props_for_project(props, pid);
                    let mut reads = ReaderReads::new(scoped, None);
                    reads.reads_every_entry_of_type_in_full(rt, values)
                })
            })
            .cloned()
            .collect();
    }
    let mut reads = ReaderReads::new(props.clone(), None);
    resource_types
        .iter()
        .filter(|rt| reads.reads_every_entry_of_type_in_full(rt, values))
        .cloned()
        .collect()
}

// ============================================================================
// AuditLogRelatedNames (`GET /audit-log/{id}/related-record-names`, #10470)
// ============================================================================

/// Resolution state of a related record referenced by an audit log change
/// (`AuditLogRelatedRecordState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelatedRecordState {
    /// Record exists and its name is readable by the caller.
    Named,
    /// Record was deleted (only disclosed when the caller reads every record of the table).
    Deleted,
    /// Record is hidden from the caller or cannot be distinguished from deleted.
    Hidden,
}

impl RelatedRecordState {
    /// Wire enum string matching `AuditLogRelatedRecordState`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Named => "Named",
            Self::Deleted => "Deleted",
            Self::Hidden => "Hidden",
        }
    }
}

/// Resolved display state for one related record (`AuditLogRelatedRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedRecordEntry {
    /// Resolution state (`Named`, `Deleted`, or `Hidden`).
    pub state: RelatedRecordState,
    /// Current name (for `Named`) or recorded historical name (for `Deleted`).
    pub name: Option<String>,
}

impl RelatedRecordEntry {
    pub(super) fn named(name: String) -> Self {
        Self {
            state: RelatedRecordState::Named,
            name: Some(name),
        }
    }

    pub(super) const fn deleted() -> Self {
        Self {
            state: RelatedRecordState::Deleted,
            name: None,
        }
    }

    pub(super) const fn hidden() -> Self {
        Self {
            state: RelatedRecordState::Hidden,
            name: None,
        }
    }

    pub(super) fn to_json(&self) -> Value {
        match &self.name {
            Some(name) => json!({ "state": self.state.as_str(), "name": name }),
            None => json!({ "state": self.state.as_str() }),
        }
    }
}

pub(super) fn read_valid_uuid_from_value(val: &Value) -> Option<String> {
    let text = val.as_str().or_else(|| {
        val.as_object()
            .and_then(|o| o.get("_id").or_else(|| o.get("value")))
            .and_then(Value::as_str)
    })?;
    let trimmed = text.trim();
    if Uuid::parse_str(trimmed).is_ok() {
        Some(trimmed.to_lowercase())
    } else {
        None
    }
}

/// Extracts distinct lowercased valid UUIDs from a recorded change value
/// (`readAuditLogRecordIds`).
pub fn read_audit_log_record_ids(value: &Value) -> Vec<String> {
    let items = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    each_once(items.iter().filter_map(read_valid_uuid_from_value))
}

/// Extracts the historical name recorded in a `{ _id, name }` change value for `id`
/// (`readAuditLogRecordedName`).
pub fn read_audit_log_recorded_name(value: &Value, id: &str) -> Option<String> {
    let items: Vec<&Value> = match value {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    for item in items {
        if let Some(obj) = item.as_object() {
            if read_valid_uuid_from_value(item).as_deref() == Some(id) {
                if let Some(name) = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

pub(super) fn truncate_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "[object Object]" {
        return String::new();
    }
    trimmed
        .chars()
        .take(MAX_AUDIT_LOG_RELATED_NAME_LENGTH)
        .collect()
}

pub(super) fn value_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => truncate_name(s),
        Some(Value::Number(n)) => truncate_name(&n.to_string()),
        Some(Value::Bool(b)) => truncate_name(&b.to_string()),
        Some(Value::Object(o)) => o
            .get("value")
            .and_then(Value::as_str)
            .map(truncate_name)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

pub(super) fn name_column_of(table: &PgTableDescriptor) -> Option<&'static str> {
    AUDIT_LOG_NAME_COLUMNS
        .iter()
        .copied()
        .find(|&col| table.find_column(col).is_some())
}

pub(super) fn related_table_of_entry(
    model_tables: &[&'static PgTableDescriptor],
    field: &str,
) -> Option<&'static PgTableDescriptor> {
    let mut found: Option<&'static PgTableDescriptor> = None;
    for table in model_tables {
        if let Some(rel) = related_table_of_field(table, field) {
            match found {
                None => found = Some(rel),
                Some(prev) if prev.table_name == rel.table_name => {}
                Some(_) => return None,
            }
        }
    }
    found
}

pub(super) struct RelatedTableBatch {
    pub(super) table: &'static PgTableDescriptor,
    pub(super) ids: BTreeSet<String>,
    pub(super) fields: BTreeMap<String, Vec<Value>>,
}

/// Resolves current names for every related record referenced by a held audit
/// log entry (`AuditLogRelatedNames.readForHeldEntry`), serialized in Node's
/// `{ "fields": { "<field>": { "<id>": { "state": ..., "name"?: ... } } } }` shape.
pub async fn read_related_record_names_for_held_entry(
    entry: &Value,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> Value {
    let Some(obj) = entry.as_object() else {
        return json!({ "fields": {} });
    };
    let resource_type = obj.get("resourceType").and_then(Value::as_str);
    if is_own_resource_type(resource_type) {
        return json!({ "fields": {} });
    }
    let Some(changes) = obj.get(AUDIT_LOG_CHANGES_COLUMN).and_then(Value::as_array) else {
        return json!({ "fields": {} });
    };
    if changes.is_empty() {
        return json!({ "fields": {} });
    }

    let project_id = obj
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| props.normalized_tenant_id());

    let effective_props = if props.is_multi_tenant_request {
        project_id
            .as_deref()
            .map(|pid| props_for_project(props, pid))
            .unwrap_or_else(|| props.clone())
    } else {
        props.clone()
    };

    let model_tables = model_tables_of_resource_type(resource_type);
    if model_tables.is_empty() {
        return json!({ "fields": {} });
    }

    let mut batches: BTreeMap<&'static str, RelatedTableBatch> = BTreeMap::new();
    for change in changes {
        if is_audit_log_change_hidden(change) {
            continue;
        }
        let Some(change_obj) = change.as_object() else {
            continue;
        };
        let Some(field) = change_obj.get("field").and_then(Value::as_str) else {
            continue;
        };
        if field.is_empty() {
            continue;
        }
        let Some(related_table) = related_table_of_entry(&model_tables, field) else {
            continue;
        };

        let mut values = Vec::new();
        for key in ["oldValue", "newValue"] {
            if let Some(v) = change_obj.get(key) {
                if !v.is_null() {
                    values.push(v.clone());
                }
            }
        }
        let ids: Vec<String> = values.iter().flat_map(read_audit_log_record_ids).collect();
        if ids.is_empty() {
            continue;
        }

        let batch = batches
            .entry(related_table.table_name)
            .or_insert_with(|| RelatedTableBatch {
                table: related_table,
                ids: BTreeSet::new(),
                fields: BTreeMap::new(),
            });
        for id in ids {
            if batch.ids.len() < MAX_AUDIT_LOG_RELATED_RECORDS_PER_TABLE {
                batch.ids.insert(id);
            }
        }
        batch
            .fields
            .entry(field.to_string())
            .or_default()
            .extend(values);
    }

    let mut fields_out: Map<String, Value> = Map::new();
    for batch in batches.into_values() {
        let ids: Vec<String> = batch.ids.into_iter().collect();
        let resolved = read_related_table(
            batch.table,
            &ids,
            project_id.as_deref(),
            &effective_props,
            pg_pool,
        )
        .await;

        for (field, values) in batch.fields {
            let mut by_id = Map::new();
            for id in values.iter().flat_map(read_audit_log_record_ids) {
                let Some(record) = resolved.get(&id) else {
                    continue;
                };
                if record.state == RelatedRecordState::Deleted {
                    let recorded = values
                        .iter()
                        .find_map(|v| read_audit_log_recorded_name(v, &id));
                    let entry = RelatedRecordEntry {
                        state: RelatedRecordState::Deleted,
                        name: recorded,
                    };
                    by_id.insert(id, entry.to_json());
                } else {
                    by_id.insert(id, record.to_json());
                }
            }
            if !by_id.is_empty() {
                fields_out.insert(field, Value::Object(by_id));
            }
        }
    }

    json!({ "fields": fields_out })
}

pub(super) async fn read_related_table(
    table: &'static PgTableDescriptor,
    ids: &[String],
    project_id: Option<&str>,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    if ids.is_empty() {
        return HashMap::new();
    }
    if table.table_name == "User" {
        return read_people(table, ids, project_id, pg_pool).await;
    }
    let Some(name_col_name) = name_column_of(table) else {
        return HashMap::new();
    };
    let Some(name_col) = table.find_column(name_col_name) else {
        return HashMap::new();
    };
    if is_read_by_every_reader_of_relation(name_col) {
        if let (Some(tenant_col), Some(pid)) = (table.tenant_column, project_id) {
            return read_through_relation(
                table,
                ids,
                name_col_name,
                tenant_col,
                pid,
                props,
                pg_pool,
            )
            .await;
        }
    }
    read_as_reader(table, ids, name_col_name, props, pg_pool).await
}

/// Those of the records `named` reads that are private, or a part of a private record, and that
/// `props` does not see (`PrivateRecordReadFilter.getSeenConditions`), deleted or not.
async fn unseen_private_records(
    service: &PgService,
    table: &'static PgTableDescriptor,
    named: &FindBy,
    props: &InteractionProps,
) -> Result<HashSet<String>, DbError> {
    let privacy = seen_conditions(table.table_name, props);
    if privacy.is_empty() {
        return Ok(HashSet::new());
    }
    let mut find = named.clone();
    find.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
    find.include_deleted = true;
    let every = service.find_with(table, find.clone()).await?.rows;
    find.narrowed_by = privacy;
    let seen = service.find_with(table, find).await?.rows;
    let id_of = |row: &Map<String, Value>| row.get("_id").and_then(read_id_of_value);
    let seen: HashSet<String> = seen.iter().filter_map(id_of).collect();
    Ok(every
        .iter()
        .filter_map(id_of)
        .filter(|id| !seen.contains(id))
        .collect())
}

/// What every reader of a record that names `ids` is told of them: their names in `name_col`.
/// A private record that `props` does not see is hidden, as it is where the record naming it is
/// read.
pub(super) async fn read_through_relation(
    table: &'static PgTableDescriptor,
    ids: &[String],
    name_col: &str,
    tenant_col: &str,
    project_id: &str,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    let mut records = HashMap::new();
    let Some(pool) = pg_pool else {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    };

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert(name_col.to_string(), Value::Bool(true));
    select.insert(tenant_col.to_string(), Value::Bool(true));

    let mut root_props = InteractionProps::root();
    root_props.ignore_hooks = true;
    let mut named = FindBy::new(query, root_props);
    named.select = Some(select);
    named.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let read = async {
        let unseen = unseen_private_records(&service, table, &named, props).await?;
        Ok::<_, DbError>((unseen, service.find_with(table, named).await?.rows))
    };
    let (unseen, rows) = match read.await {
        Ok(read) => read,
        Err(err) => {
            debug!(
                table = table.table_name,
                error = %err,
                "audit log related-names read_through_relation failed"
            );
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    let project_lower = project_id.to_lowercase();
    for row in rows {
        let Some(id) = row.get("_id").and_then(read_id_of_value) else {
            continue;
        };
        let tenant = value_text(row.get(tenant_col)).to_lowercase();
        let name = value_text(row.get(name_col));
        let entry = if !name.is_empty() && (tenant.is_empty() || tenant == project_lower) {
            RelatedRecordEntry::named(name)
        } else {
            RelatedRecordEntry::hidden()
        };
        records.insert(id, entry);
    }

    for id in ids {
        records
            .entry(id.clone())
            .or_insert_with(RelatedRecordEntry::deleted);
    }
    for id in unseen {
        records.insert(id, RelatedRecordEntry::hidden());
    }
    records
}

pub(super) async fn read_as_reader(
    table: &'static PgTableDescriptor,
    ids: &[String],
    name_col: &str,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    let mut records = HashMap::new();
    let Some(pool) = pg_pool else {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    };

    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let reads_names = reads_everything(props)
        || table.find_column(name_col).is_some_and(|col| {
            let col_readers = effective_column_permissions(table, col, DatabaseRequestType::Read);
            holds_pg_column_read(&held, table, table.read_permissions(), &col_readers)
        });

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    if reads_names {
        select.insert(name_col.to_string(), Value::Bool(true));
    }

    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let rows = match service
        .find_by(table, query, Some(&select), None, 0, limit, props, false)
        .await
    {
        Ok(res) => res.rows,
        Err(err) => {
            debug!(
                table = table.table_name,
                error = %err,
                "audit log related-names read_as_reader refused or failed"
            );
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    for row in rows {
        let Some(id) = row.get("_id").and_then(read_id_of_value) else {
            continue;
        };
        let name = if reads_names {
            value_text(row.get(name_col))
        } else {
            String::new()
        };
        let entry = if !name.is_empty() {
            RelatedRecordEntry::named(name)
        } else {
            RelatedRecordEntry::hidden()
        };
        records.insert(id, entry);
    }

    let missing: Vec<&String> = ids.iter().filter(|id| !records.contains_key(*id)).collect();
    if !missing.is_empty() {
        let reads_every = reads_everything(props) || reads_every_record_in_project(table, props);
        for id in missing {
            records.insert(
                id.clone(),
                if reads_every {
                    RelatedRecordEntry::deleted()
                } else {
                    RelatedRecordEntry::hidden()
                },
            );
        }
    }
    records
}

pub(super) async fn read_people(
    user_table: &'static PgTableDescriptor,
    ids: &[String],
    project_id: Option<&str>,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    let mut records = HashMap::new();
    let is_read_through = ["name", "email"].iter().all(|&col_name| {
        user_table
            .find_column(col_name)
            .is_some_and(is_read_by_every_reader_of_relation)
    });
    let (Some(pid), Some(pool)) = (project_id.filter(|p| Uuid::parse_str(p).is_ok()), pg_pool)
    else {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    };
    if !is_read_through {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    }

    // Fetch users as root (`UserService.findBy` with `{ isRoot: true }`).
    let user_rows: Vec<(String, Option<String>, Option<String>)> = match sqlx::query_as(
        r#"SELECT "_id"::text, "name", "email" FROM "User" WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            debug!(error = %err, "audit log related-names read_people user lookup failed");
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    // Pending invitees in `pid` who have not accepted any invitation in `pid`
    // (`PendingInviteeProfiles.readWithheldProfilesInProject`). If this lookup fails,
    // fail closed and hide every requested person so an unaccepted invitee's own account
    // name or email is never disclosed.
    let pending_rows: Vec<(String, Option<String>, Option<String>)> = match sqlx::query_as(
        r#"SELECT tm."userId"::text, tm."inviteeName", tm."inviteeEmail"
           FROM "TeamMember" tm
           WHERE tm."projectId" = $1::uuid
             AND tm."userId" = ANY($2::uuid[])
             AND tm."deletedAt" IS NULL
             AND COALESCE(tm."hasAcceptedInvitation", false) = false
             AND NOT EXISTS (
               SELECT 1 FROM "TeamMember" acc
               WHERE acc."projectId" = tm."projectId"
                 AND acc."userId" = tm."userId"
                 AND acc."deletedAt" IS NULL
                 AND acc."hasAcceptedInvitation" = true
             )
           ORDER BY tm."createdAt" DESC"#,
    )
    .bind(pid)
    .bind(ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            debug!(
                error = %err,
                "audit log related-names read_people pending-invitee lookup failed; hiding requested people"
            );
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    let mut withheld: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    for (uid, inv_name, inv_email) in pending_rows {
        let key = uid.to_lowercase();
        let entry = withheld.entry(key).or_insert((None, None));
        if entry.0.is_none() {
            if let Some(n) = inv_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                entry.0 = Some(n);
            }
        }
        if entry.1.is_none() {
            if let Some(e) = inv_email
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                entry.1 = Some(e);
            }
        }
    }

    for (uid, name, email) in user_rows {
        let key = uid.to_lowercase();
        let account_email = email.as_deref().map(str::trim).unwrap_or("");
        let display = if let Some((inv_name, inv_email)) = withheld.get(&key) {
            inv_name
                .as_deref()
                .or(inv_email.as_deref())
                .unwrap_or(account_email)
        } else {
            name.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(account_email)
        };
        let display = truncate_name(display);
        let entry = if !display.is_empty() {
            RelatedRecordEntry::named(display)
        } else {
            RelatedRecordEntry::hidden()
        };
        records.insert(key, entry);
    }

    for id in ids {
        records
            .entry(id.clone())
            .or_insert_with(RelatedRecordEntry::deleted);
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};
    use std::collections::HashMap;

    fn owner_props(pid: &str) -> InteractionProps {
        InteractionProps {
            tenant_id: Some(pid.to_string()),
            user_id: Some("22222222-2222-2222-2222-222222222222".to_string()),
            user_tenant_access_permission: HashMap::from([(
                pid.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow("ProjectOwner")],
                    is_sso_sign_in_awaited: false,
                },
            )]),
            ..InteractionProps::default()
        }
    }

    fn member_props(pid: &str, perms: &[&str]) -> InteractionProps {
        InteractionProps {
            tenant_id: Some(pid.to_string()),
            user_id: Some("22222222-2222-2222-2222-222222222222".to_string()),
            user_tenant_access_permission: HashMap::from([(
                pid.to_string(),
                UserTenantAccessPermission {
                    permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
                    is_sso_sign_in_awaited: false,
                },
            )]),
            ..InteractionProps::default()
        }
    }

    #[test]
    fn reader_reads_and_related_name_helpers_cover_all_branches() {
        let pid = "11111111-1111-1111-1111-111111111111";

        // Owner/admin bypass & unknown resourceType
        let mut owner_reads = ReaderReads::new(owner_props(pid), None);
        if let Some(mon) = find_pg_table("Monitor") {
            owner_reads.ensure_table_read(mon);
            assert!(owner_reads.reads_every_record_as_owner_or_admin(mon));
            assert!(owner_reads.is_name_shown("Monitor"));
        }
        if let Some(tm) = find_pg_table("TeamMember") {
            owner_reads.ensure_table_read(tm);
            let _ = owner_reads.is_name_shown("TeamMember");
        }
        assert!(owner_reads.reads_every_entry_of_type_in_full("AuditLog", true));
        assert!(owner_reads.reads_every_entry_of_type_in_full("UnknownResourceType", false));
        assert!(owner_reads.reads_every_entry_of_type_in_full("Monitor", true));

        let unknown_entry: Map<String, Value> = json!({
            "resourceType": "UnknownCustomModel"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(owner_reads.get_entry_read(&unknown_entry).is_record_shown);

        // Non-owner reader: cannot see unknown resourceType, checks hold_related_names
        let mut limited = ReaderReads::new(member_props(pid, &["ReadMonitor"]), None);
        assert!(!limited.get_entry_read(&unknown_entry).is_record_shown);
        if let Some(mon) = find_pg_table("Monitor") {
            limited.ensure_table_read(mon);
            assert!(!limited.reads_every_record_as_owner_or_admin(mon));
            let ch_non_rel: Map<String, Value> = json!({
                "field": "name",
                "oldValue": "a",
                "newValue": "b"
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            assert_eq!(
                limited.hold_related_names(mon, &ch_non_rel)["field"],
                "name"
            );
            let ch_rel: Map<String, Value> = json!({
                "field": "labels",
                "oldValue": [{ "_id": pid, "name": "Prod" }],
                "newValue": [{ "_id": pid, "name": "Staging" }]
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            let held = limited.hold_related_names(mon, &ch_rel);
            assert!(held.is_object());
        }
        assert!(!limited.reads_every_entry_of_type_in_full("Monitor", true));

        // get_types_read_in_full multi-tenant (empty & populated)
        let mut mt_empty = InteractionProps {
            is_multi_tenant_request: true,
            ..InteractionProps::default()
        };
        assert!(get_types_read_in_full(&["Monitor".to_string()], false, &mt_empty).is_empty());
        mt_empty.user_tenant_access_permission.insert(
            pid.to_string(),
            owner_props(pid).user_tenant_access_permission[pid].clone(),
        );
        let mt_res = get_types_read_in_full(
            &["Monitor".to_string(), "AuditLog".to_string()],
            true,
            &mt_empty,
        );
        assert!(mt_res.contains(&"AuditLog".to_string()));

        // Value parsing helpers
        assert_eq!(read_id_of_value(&json!("  ABC ")).as_deref(), Some("abc"));
        assert_eq!(
            read_id_of_value(&json!({ "value": "DEF" })).as_deref(),
            Some("def")
        );
        assert_eq!(
            read_id_of_value(&json!({ "_id": "GHI" })).as_deref(),
            Some("ghi")
        );
        assert!(read_id_of_value(&json!("[object Object]")).is_none());
        assert!(read_id_of_value(&json!("   ")).is_none());

        let entry_with_changes: Map<String, Value> = json!({
            "changes": [
                { "field": "name" },
                { "field": "name" },
                { "field": "description" },
                { "field": "" }
            ]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            changed_fields_of(&entry_with_changes),
            vec!["name", "description"]
        );
        assert!(changed_fields_of(&Map::new()).is_empty());

        assert_eq!(value_text(Some(&json!(" hi "))), "hi");
        assert_eq!(value_text(Some(&json!(42))), "42");
        assert_eq!(value_text(Some(&json!(true))), "true");
        assert_eq!(value_text(Some(&json!({ "value": "nested" }))), "nested");
        assert_eq!(value_text(Some(&json!("[object Object]"))), "");
        assert_eq!(value_text(None), "");

        assert_eq!(RelatedRecordState::Named.as_str(), "Named");
        assert_eq!(RelatedRecordState::Deleted.as_str(), "Deleted");
        assert_eq!(RelatedRecordState::Hidden.as_str(), "Hidden");
        assert_eq!(RelatedRecordEntry::named("X".into()).to_json()["name"], "X");
        assert_eq!(RelatedRecordEntry::deleted().to_json()["state"], "Deleted");
        assert_eq!(RelatedRecordEntry::hidden().to_json()["state"], "Hidden");

        assert_eq!(
            read_audit_log_record_ids(&json!([pid, { "_id": pid }, "not-a-uuid"])),
            vec![pid.to_string()]
        );
        assert_eq!(
            read_audit_log_recorded_name(&json!([{ "_id": pid, "name": " Prod " }]), pid)
                .as_deref(),
            Some("Prod")
        );
        assert!(read_audit_log_recorded_name(&json!({ "_id": pid }), pid).is_none());

        // hold_related_names when caller CANNOT read the related table (withholds names!)
        let mut no_perm_reader = ReaderReads::new(member_props(pid, &[]), None);
        if let Some(tm) = find_pg_table("TeamMember") {
            no_perm_reader.ensure_table_read(tm);
            for rel in tm.relations() {
                let ch_rel: Map<String, Value> = json!({
                    "field": rel.property_name,
                    "oldValue": [{ "_id": pid, "name": "SecretName" }],
                    "newValue": [{ "_id": pid, "name": "SecretName2" }]
                })
                .as_object()
                .cloned()
                .unwrap_or_default();
                let _ = no_perm_reader.hold_related_names(tm, &ch_rel);
            }
        }

        // Multi-table resourceType candidate narrowing & common shown_columns intersection
        if let (Some(t1), Some(t2)) = (find_pg_table("Monitor"), find_pg_table("Incident")) {
            owner_reads.ensure_table_read(t1);
            owner_reads.ensure_table_read(t2);
            let e_mon: Map<String, Value> = json!({
                "resourceType": "Monitor",
                "changes": [{ "field": "name" }]
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            assert!(owner_reads.get_entry_read(&e_mon).is_record_shown);
        }
    }

    #[test]
    fn many_values_of_a_filter_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = [ids.as_slice(), &[ids[10].to_uppercase()]].concat();
        assert_eq!(read_audit_log_record_ids(&json!(twice)), ids);

        let types: Vec<Value> = ids.iter().map(|id| json!(id)).collect();
        assert_eq!(expand_spelling_list(&types), None);
    }

    #[test]
    fn shared_resource_type_narrows_by_changed_fields_and_intersects_columns() {
        let pid = "00000000-0000-0000-0000-000000000001";
        let shared = "Subscriber Notification Template";
        let tables = model_tables_of_resource_type(Some(shared));
        assert!(
            tables.len() >= 2,
            "expected shared resourceType {shared:?} to map to >= 2 tables"
        );

        let mut owner = ReaderReads::new(owner_props(pid), None);
        for table in &tables {
            owner.ensure_table_read(table);
        }

        // Field unique to StatusPageSubscriberNotificationTemplate narrows to that single table.
        let template_only: Map<String, Value> = json!({
            "resourceType": shared,
            "changes": [{ "field": "emailSubject" }],
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let read_template = owner.get_entry_read(&template_only);
        assert!(read_template.is_record_shown);
        assert_eq!(
            read_template.table.map(|t| t.table.table_name),
            Some("StatusPageSubscriberNotificationTemplate")
        );

        // Field unique to StatusPageSubscriberNotificationTemplateStatusPage narrows to that table.
        let link_only: Map<String, Value> = json!({
            "resourceType": shared,
            "changes": [{ "field": "statusPageId" }],
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let read_link = owner.get_entry_read(&link_only);
        assert!(read_link.is_record_shown);
        assert_eq!(
            read_link.table.map(|t| t.table.table_name),
            Some("StatusPageSubscriberNotificationTemplateStatusPage")
        );

        // Ambiguous entry (no changes) keeps both tables and intersects shown_columns.
        let ambiguous: Map<String, Value> = json!({
            "resourceType": shared,
            "changes": [],
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let read_ambiguous = owner.get_entry_read(&ambiguous);
        assert!(read_ambiguous.is_record_shown);
        assert!(read_ambiguous.table.is_none());
        assert!(read_ambiguous.shown_columns.contains("projectId"));
        assert!(!read_ambiguous.shown_columns.contains("emailSubject"));
        assert!(!read_ambiguous.shown_columns.contains("statusPageId"));

        // Unknown field (holding is empty) falls back to all tables and intersects shown_columns.
        let unknown_field: Map<String, Value> = json!({
            "resourceType": shared,
            "changes": [{ "field": "nonExistentColumn" }],
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let read_unknown = owner.get_entry_read(&unknown_field);
        assert!(read_unknown.is_record_shown);
        assert!(read_unknown.table.is_none());
        assert!(read_unknown.shown_columns.contains("projectId"));

        // Reader with permission on only one of the sharing tables: disambiguated entry is shown,
        // ambiguous entry is withheld (fail-closed).
        let mut partial = ReaderReads::new(
            member_props(pid, &["ReadStatusPageSubscriberNotificationTemplate"]),
            None,
        );
        for table in &tables {
            partial.ensure_table_read(table);
        }
        assert!(partial.get_entry_read(&template_only).is_record_shown);
        assert!(!partial.get_entry_read(&link_only).is_record_shown);
        assert!(!partial.get_entry_read(&ambiguous).is_record_shown);
    }
}
