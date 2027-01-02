//! `RbacEngine` checks of what a privileged caller (`is_master_admin`, including the Master API Key)
//! reads, filters by and sorts by.

use super::engine_columns_write::{
    asks_whether_filled_in, is_never_selectable_by_api, is_of_retired_columns, is_protected,
    is_unfilterable_secret_column, too_many_relations,
};
use super::*;
use crate::query::where_clause::{MAX_FILTER_RELATION_DEPTH, NESTED_FILTER_GROUPS};

impl RbacEngine {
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
