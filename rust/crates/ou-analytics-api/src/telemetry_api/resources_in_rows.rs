//! How many rows come from each host, cluster or other resource of a sidebar: as many as a click
//! on it lists. The sums per minute know the one resource that a row is filed under, and that is
//! its service most often. On which host and in which cluster the service ran, and which
//! database it called, the row says beside it, so these are counted in the rows.

use super::*;
use crate::query_rewrites::{is_named_in_rows, named_resources, naming_attribute};
use sqlx::PgPool;
use std::collections::BTreeSet;

/// The most rows that are looked at, unless the operator allows fewer, and for how long: the page
/// waits for the slowest count of its sidebar.
const MOST_ROWS: u64 = 50_000_000;
const MOST_SECONDS: u32 = 10;

/// The IDs of the resources that each name stands for: of one, most often.
type Named = BTreeMap<String, BTreeSet<String>>;

/// The resources of a sidebar that rows name, and how.
#[derive(Default)]
pub(super) struct ResourcesInRows {
    facets: BTreeSet<String>,
    ids: BTreeSet<String>,
    by_entity_key: Named,
    /// By the values of the attributes that name some.
    by_attribute: BTreeMap<&'static str, Named>,
}

impl ResourcesInRows {
    /// Those among `listed`, the resources of each facet.
    pub(super) async fn of(
        pool: &PgPool,
        project_id: &str,
        listed: &HashMap<String, Vec<ListedResource>>,
    ) -> Result<Self, AnalyticsApiError> {
        let mut found = Self::default();
        for (facet, resources) in listed {
            if resources.is_empty() || !is_named_in_rows(facet) {
                continue;
            }
            let ids = ids_of(resources);
            let named = named_resources(pool, project_id, facet, &ids)
                .await
                .map_err(|error| {
                    AnalyticsApiError::Internal(format!(
                        "How rows name the resources of a sidebar could not be read: {error}"
                    ))
                })?;
            for resource in named {
                for key in resource.entity_keys {
                    let known_by = found.by_entity_key.entry(key).or_default();
                    known_by.insert(resource.id.clone());
                }
                if let Some((attribute, value)) = naming_attribute(facet).zip(resource.identifier) {
                    let values = found.by_attribute.entry(attribute).or_default();
                    values.entry(value).or_default().insert(resource.id);
                }
            }
            found.ids.extend(ids);
            found.facets.insert(facet.clone());
        }
        Ok(found)
    }

    /// Whether the resources of the facet `key` are among them.
    pub(super) fn are_of(&self, key: &str) -> bool {
        self.facets.contains(key)
    }

    /// What `settings` allow, or less: every page with a sidebar asks for this.
    pub(super) fn limited(settings: QuerySettings) -> QuerySettings {
        let allowed = QueryGuardrailTier::Interactive.limits().max_rows_to_read;
        QuerySettings {
            max_execution_time_secs: Some(MOST_SECONDS),
            max_rows_to_read: Some(MOST_ROWS.min(allowed)),
            ..settings
        }
    }

    /// Appends the count of the rows that each resource has. `push_rows` appends their table and
    /// the filters of the request.
    pub(super) fn push_counts(
        &self,
        stmt: &mut Statement,
        push_rows: impl Fn(&mut Statement) -> Result<(), AnalyticsApiError>,
    ) -> Result<(), AnalyticsApiError> {
        stmt.push_sql("SELECT 0 AS facet, resource AS value, count() AS count FROM (");
        for (place, (condition, reads_attributes)) in self.parts().into_iter().enumerate() {
            if place > 0 {
                stmt.push_sql(" UNION ALL ");
            }
            stmt.push_sql("SELECT ");
            self.push_resources_of_a_row(stmt, reads_attributes);
            stmt.push_sql(" AS resource FROM ");
            push_rows(stmt)?;
            stmt.push_sql(&condition);
        }
        stmt.push_sql(") WHERE resource IN ");
        let ids: Vec<String> = self.ids.iter().cloned().collect();
        stmt.push_text_array_param(&ids, ParamOptions::plain());
        stmt.push_sql(" GROUP BY resource");
        Ok(())
    }

    /// The rows in one or two parts, each with whether its attributes are read. These are most of
    /// what a row holds, and one that names its host and its cluster by their keys has nothing
    /// more to say of them.
    fn parts(&self) -> Vec<(String, bool)> {
        let attributes = self.by_attribute.keys();
        let columns: Option<Vec<&str>> = attributes.map(|name| key_column(name)).collect();
        match columns {
            None => vec![(String::new(), true)],
            Some(columns) if columns.is_empty() => vec![(String::new(), false)],
            Some(columns) => {
                let named = format!("{} != ''", columns.join(" != '' AND "));
                vec![
                    (format!(" AND ({named})"), false),
                    (format!(" AND NOT ({named})"), true),
                ]
            }
        }
    }

    /// Appends the IDs of all resources that a row comes from, each once, and a row for each.
    fn push_resources_of_a_row(&self, stmt: &mut Statement, reads_attributes: bool) {
        stmt.push_sql("arrayJoin(arrayDistinct(splitByChar(',', arrayStringConcat(arrayConcat(");
        stmt.push_sql("[primaryEntityId]");
        if !self.by_entity_key.is_empty() {
            stmt.push_sql(", arrayMap(entityKey -> ");
            push_ids_of(stmt, &Statement::from_sql("entityKey"), &self.by_entity_key);
            stmt.push_sql(", entityKeys)");
        }
        for (attribute, named) in self.by_attribute.iter().filter(|_| reads_attributes) {
            let mut value = Statement::from_sql("attributes[");
            value.push_text_param(attribute, ParamOptions::plain());
            value.push_sql("]");
            stmt.push_sql(", [");
            push_ids_of(stmt, &value, named);
            stmt.push_sql("]");
        }
        stmt.push_sql("), ','))))");
    }
}

/// The column with the key of the entity that `attribute` names, where a row has one.
fn key_column(attribute: &str) -> Option<&'static str> {
    match attribute {
        "resource.host.name" => Some("hostEntityKey"),
        "resource.k8s.cluster.name" => Some("k8sClusterEntityKey"),
        _ => None,
    }
}

/// Appends the IDs of the resources that `name` stands for, with commas between them; an empty
/// text where it stands for none.
fn push_ids_of(stmt: &mut Statement, name: &Statement, named: &Named) {
    let names: Vec<String> = named.keys().cloned().collect();
    let ids: Vec<String> = named
        .values()
        .map(|ids| ids.iter().map(String::as_str).collect::<Vec<_>>().join(","))
        .collect();
    stmt.push_sql("transform(");
    stmt.append(name);
    stmt.push_sql(", ");
    stmt.push_text_array_param(&names, ParamOptions::plain());
    stmt.push_sql(", ");
    stmt.push_text_array_param(&ids, ParamOptions::plain());
    stmt.push_sql(", '')");
}
