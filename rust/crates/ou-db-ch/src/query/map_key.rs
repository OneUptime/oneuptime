//! How a statement reads one key of a row's map.

use super::*;

/// What stands in front of an attribute of the resource among a row's attributes.
const OF_RESOURCE: &str = "resource.";

/// The key under which a row's attributes hold the attribute `key` of its resource. A key that
/// names the resource itself has no other.
pub fn resource_attribute_key(key: &str) -> Option<String> {
    (!key.starts_with(OF_RESOURCE)).then(|| format!("{OF_RESOURCE}{key}"))
}

/// The keys under which a row may hold the attribute `key`: as its own, and as its resource's.
pub fn attribute_keys(key: &str) -> Vec<String> {
    std::iter::once(key.to_string())
        .chain(resource_attribute_key(key))
        .collect()
}

/// What a row of telemetry says of the attribute `key`: its own attribute, else its resource's,
/// else ''.
pub fn attribute_value(key: &str) -> Statement {
    attribute_value_in("attributes", key)
}

/// [`attribute_value`] of a row that holds its attributes under the name `attributes`.
pub fn attribute_value_in(attributes: &str, key: &str) -> Statement {
    MapKey::of_attributes(attributes, key).value()
}

/// Whether a row of telemetry has the attribute `key`, as its own or as its resource's.
pub fn has_attribute(key: &str) -> Statement {
    MapKey::of_attributes("attributes", key).is_present()
}

/// One key of a map, as a filter, a group or a list reads it.
///
/// A row's attributes are its own and those of the resource that sent it, which stand beside them
/// with `resource.` in front. Whoever asks for `service.name` asks what the row says of its
/// service, wherever it says so. Such a key is the row's own attribute, else its resource's, as a
/// drop filter reads it. A key of any other map, such as a tag of a cost, is read as written.
#[derive(Debug, Clone)]
pub(super) struct MapKey<'a> {
    /// The map, as the statement names it.
    map: Statement,
    /// The column that lists the map's keys: a read skips the rows by it that have none of them.
    listed_in: Option<Statement>,
    pub(super) key: &'a str,
    /// The key that is read where the row does not have `key`.
    or_else: Option<String>,
}

impl<'a> MapKey<'a> {
    /// `key` of `map`, which holds a row's attributes.
    pub(super) fn of_attributes(map: &str, key: &'a str) -> Self {
        Self {
            map: Statement::from_sql(map),
            listed_in: None,
            key,
            or_else: resource_attribute_key(key),
        }
    }

    /// `key` of `map`, which holds something else than attributes.
    pub(super) fn as_written(map: &str, key: &'a str) -> Self {
        Self {
            map: Statement::from_sql(map),
            listed_in: None,
            key,
            or_else: None,
        }
    }

    /// `key` of the map column `column` of `table`.
    pub(super) fn of_column(
        table: &ChTableDescriptor,
        column: &ChColumnDescriptor,
        key: &'a str,
        table_alias: Option<&str>,
    ) -> Self {
        let named = |name: &str| {
            let mut reference = Statement::new();
            reference.push_column_ref(name, table_alias);
            reference
        };
        let holds_attributes = column.key == "attributes";
        Self {
            map: named(column.key),
            // Node also prunes KubernetesCostAllocationV1.labels on labelKeys (its
            // mapKeysColumn); that only skips granules, so leaving it out reads more and answers
            // the same.
            listed_in: (holds_attributes && table.find_column("attributeKeys").is_some())
                .then(|| named("attributeKeys")),
            key,
            or_else: holds_attributes
                .then(|| resource_attribute_key(key))
                .flatten(),
        }
    }

    /// The keys a row may hold the value under.
    fn keys(&self) -> Vec<String> {
        std::iter::once(self.key.to_string())
            .chain(self.or_else.clone())
            .collect()
    }

    /// What the map holds under `key`, '' when nothing.
    fn at(&self, key: &str) -> Statement {
        let mut value = self.map.clone();
        value.push_sql("[");
        value.push_text_param(key, ParamOptions::plain());
        value.push_sql("]");
        value
    }

    /// Whether the map has `key`.
    fn has(&self, key: &str) -> Statement {
        let mut has = Statement::from_sql("mapContains(");
        has.append(&self.map);
        has.push_sql(", ");
        has.push_text_param(key, ParamOptions::plain());
        has.push_sql(")");
        has
    }

    /// The value of the row, '' when it has none.
    pub(super) fn value(&self) -> Statement {
        let Some(or_else) = &self.or_else else {
            return self.at(self.key);
        };
        let mut value = Statement::from_sql("if(");
        value.append(&self.has(self.key));
        value.push_sql(", ");
        value.append(&self.at(self.key));
        value.push_sql(", ");
        value.append(&self.at(or_else));
        value.push_sql(")");
        value
    }

    /// Whether the row has a value.
    pub(super) fn is_present(&self) -> Statement {
        let Some(or_else) = &self.or_else else {
            return self.has(self.key);
        };
        let mut is_present = Statement::from_sql("(");
        is_present.append(&self.has(self.key));
        is_present.push_sql(" OR ");
        is_present.append(&self.has(or_else));
        is_present.push_sql(")");
        is_present
    }

    /// Whether the row's value `v` meets `predicate`. The key is found in any case: a person typed
    /// both.
    pub(super) fn holds(&self, predicate: &Statement) -> Statement {
        let is_key = |key: &str| {
            let mut is_key = Statement::from_sql("lowerUTF8(k) = lowerUTF8(");
            is_key.push_text_param(key, ParamOptions::plain());
            is_key.push_sql(")");
            is_key
        };
        let mut holds = Statement::from_sql("arrayExists((k, v) -> ");
        match &self.or_else {
            None => {
                holds.append(&is_key(self.key));
            }
            Some(or_else) => {
                holds.push_sql("(");
                holds.append(&is_key(self.key));
                holds.push_sql(" OR (NOT ");
                holds.append(&self.has(self.key));
                holds.push_sql(" AND ");
                holds.append(&is_key(or_else));
                holds.push_sql("))");
            }
        }
        holds.push_sql(" AND ");
        holds.append(predicate);
        holds.push_sql(", mapKeys(");
        holds.append(&self.map);
        holds.push_sql("), mapValues(");
        holds.append(&self.map);
        holds.push_sql("))");
        holds
    }

    /// Appends that the row lists the key, for a filter that only a row with a value meets.
    pub(super) fn push_is_listed(&self, stmt: &mut Statement) {
        let Some(listed_in) = &self.listed_in else {
            return;
        };
        stmt.push_sql(" AND (empty(");
        stmt.append(listed_in);
        stmt.push_sql(") OR hasAny(");
        stmt.append(listed_in);
        stmt.push_sql(", ");
        stmt.push_text_array_param(&self.keys(), ParamOptions::plain());
        stmt.push_sql("))");
    }

    /// Appends what a read skips the rows without any of `values` by: that they list the key, and
    /// hold one of the values under some key. ClickHouse looks a value up in the index of a map's
    /// values where `map[key]` is compared with it, but not where the value may come from either
    /// of two keys. A row without a value reads as '', so that one is not looked for.
    pub(super) fn push_may_be_one_of(&self, stmt: &mut Statement, values: &[String]) {
        if values.iter().any(String::is_empty) {
            return;
        }
        self.push_is_listed(stmt);
        if self.or_else.is_some() {
            stmt.push_sql(" AND indexHint(");
            stmt.append(&map_holds_a_value(&self.map, values));
            stmt.push_sql(")");
        }
    }
}

/// Whether a value of `map`, under whatever key, is one of `values`.
pub(super) fn map_holds_a_value(map: &Statement, values: &[String]) -> Statement {
    let opts = if any_kept_out_of_plan(values) {
        ParamOptions::read_by_index()
    } else {
        ParamOptions::plain()
    };
    let mut stmt = Statement::new();
    if let [value] = values {
        stmt.push_sql("has(mapValues(");
        stmt.append(map);
        stmt.push_sql("), ");
        stmt.push_text_param(value, opts);
    } else {
        stmt.push_sql("hasAny(mapValues(");
        stmt.append(map);
        stmt.push_sql("), ");
        stmt.push_text_array_param(values, opts);
    }
    stmt.push_sql(")");
    stmt
}
