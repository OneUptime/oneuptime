//! A status page's contents read from Node's tables (#14031): each
//! [`ContentRead`] as one statement, every row read as one JSON object of
//! what its selection names, related rows inside it.

use crate::node_rows::{ContentRead, Filter, NodeRow, Order, Related, Selection};
use crate::pg_store::{failed, PgPlatformStore};
use crate::state::StoreResult;
use sqlx::{Postgres, QueryBuilder, Row};

impl PgPlatformStore {
    /// The rows `read` reaches, as Node's `findBy` reads them as root.
    pub(crate) async fn read_content_rows(&self, read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        let mut aliases = 0usize;
        let mut query: QueryBuilder<Postgres> = QueryBuilder::new("SELECT ");
        query.push(object_sql(read.selection, "t0", &mut aliases));
        query.push(format!(
            " AS \"row\" FROM {} t0 WHERE t0.\"deletedAt\" IS NULL",
            ident(read.selection.table)
        ));
        for filter in &read.filters {
            push_filter(&mut query, filter);
        }
        query.push(" ORDER BY ");
        for (column, order) in read.order {
            query.push(format!("t0.{} {}, ", ident(column), direction(*order)));
        }
        query.push("t0.\"_id\" ASC");
        if let Some(limit) = read.limit {
            query.push(" LIMIT ");
            query.push_bind(i64::from(limit));
        }
        let rows = query.build().fetch_all(self.pool()).await.map_err(failed)?;
        rows.iter()
            .map(|row| {
                row.try_get::<sqlx::types::Json<NodeRow>, _>("row")
                    .map(|json| json.0)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    }
}

/// A quoted identifier.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A quoted text literal.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn direction(order: Order) -> &'static str {
    match order {
        Order::Ascending => "ASC",
        Order::Descending => "DESC",
    }
}

/// `jsonb_build_object(...)` of what `selection` names of the row `alias`
/// reads, its related rows read by subqueries.
fn object_sql(selection: &Selection, alias: &str, aliases: &mut usize) -> String {
    let mut pairs: Vec<String> = std::iter::once(&"_id")
        .chain(selection.columns)
        .map(|column| format!("{}, {alias}.{}", literal(column), ident(column)))
        .collect();
    for related in selection.related {
        *aliases += 1;
        let inner = format!("t{aliases}");
        match related {
            Related::One {
                name,
                key,
                selection,
            } => pairs.push(format!(
                "{}, (SELECT {} FROM {} {inner} WHERE {inner}.\"_id\" = {alias}.{} AND {inner}.\"deletedAt\" IS NULL)",
                literal(name),
                object_sql(selection, &inner, aliases),
                ident(selection.table),
                ident(key),
            )),
            Related::Many {
                name,
                join_table,
                owner,
                other,
                selection,
            } => {
                let pair = format!("{inner}j");
                pairs.push(format!(
                    "{}, COALESCE((SELECT jsonb_agg({}) FROM {} {pair} JOIN {} {inner} ON {inner}.\"_id\" = {pair}.{} WHERE {pair}.{} = {alias}.\"_id\" AND {inner}.\"deletedAt\" IS NULL), '[]'::jsonb)",
                    literal(name),
                    object_sql(selection, &inner, aliases),
                    ident(join_table),
                    ident(selection.table),
                    ident(other),
                    ident(owner),
                ));
            }
        }
    }
    format!("jsonb_build_object({})", pairs.join(", "))
}

/// ` AND <filter>` on the row `t0` reads.
fn push_filter(query: &mut QueryBuilder<Postgres>, filter: &Filter) {
    match filter {
        Filter::Is(column, id) => {
            query.push(format!(" AND t0.{} = ", ident(column)));
            query.push_bind(*id);
        }
        Filter::IsAnyOf(_, ids) | Filter::Pairs { ids, .. } if ids.is_empty() => {
            query.push(" AND FALSE");
        }
        Filter::IsAnyOf(column, ids) => {
            query.push(format!(" AND t0.{} = ANY(", ident(column)));
            query.push_bind(ids.clone());
            query.push(")");
        }
        Filter::Flag(column, value) => {
            query.push(format!(" AND t0.{} = ", ident(column)));
            query.push_bind(*value);
        }
        Filter::IsNull(column) => {
            query.push(format!(" AND t0.{} IS NULL", ident(column)));
        }
        Filter::IsNotTrue(column) => {
            let column = ident(column);
            query.push(format!(" AND (t0.{column} IS NULL OR t0.{column} = FALSE)"));
        }
        Filter::Pairs {
            join_table,
            owner,
            other,
            ids,
        } => {
            query.push(format!(
                " AND EXISTS (SELECT 1 FROM {} p WHERE p.{} = t0.\"_id\" AND p.{} = ANY(",
                ident(join_table),
                ident(owner),
                ident(other),
            ));
            query.push_bind(ids.clone());
            query.push("))");
        }
        Filter::AtOrBefore(column, at) => {
            query.push(format!(" AND (t0.{} <= ", ident(column)));
            query.push_bind(*at);
            query.push(")");
        }
        Filter::AtOrAfter(column, at) => {
            query.push(format!(" AND (t0.{} >= ", ident(column)));
            query.push_bind(*at);
            query.push(")");
        }
        Filter::AtOrBeforeOrUnset(column, at) => {
            let column = ident(column);
            query.push(format!(" AND (t0.{column} <= "));
            query.push_bind(*at);
            query.push(format!(" OR t0.{column} IS NULL)"));
        }
        Filter::AfterOrUnset(column, at) => {
            let column = ident(column);
            query.push(format!(" AND (t0.{column} > "));
            query.push_bind(*at);
            query.push(format!(" OR t0.{column} IS NULL)"));
        }
        Filter::AtOrAfterOrUnset(column, at) => {
            let column = ident(column);
            query.push(format!(" AND (t0.{column} >= "));
            query.push_bind(*at);
            query.push(format!(" OR t0.{column} IS NULL)"));
        }
        Filter::Within(column, from, to) => {
            let column = ident(column);
            query.push(format!(" AND (t0.{column} >= "));
            query.push_bind(*from);
            query.push(format!(" AND t0.{column} <= "));
            query.push_bind(*to);
            query.push(")");
        }
        Filter::IncidentReach {
            status_page_id,
            monitor_ids,
        } => {
            query.push(" AND (EXISTS (SELECT 1 FROM \"IncidentMonitor\" im WHERE im.\"incidentId\" = t0.\"_id\" AND im.\"monitorId\" = ANY(");
            query.push_bind(monitor_ids.clone());
            query.push(")) OR (t0.\"isScopedToStatusPages\" = TRUE AND NOT EXISTS (SELECT 1 FROM \"IncidentMonitor\" im WHERE im.\"incidentId\" = t0.\"_id\") AND EXISTS (SELECT 1 FROM \"IncidentStatusPage\" sp WHERE sp.\"incidentId\" = t0.\"_id\" AND sp.\"statusPageId\" = ");
            query.push_bind(*status_page_id);
            query.push(")))");
        }
        Filter::IncidentCategory {
            status_page_id,
            category_id,
        } => {
            query.push(if category_id.is_some() {
                " AND EXISTS ("
            } else {
                " AND NOT EXISTS ("
            });
            query.push("SELECT 1 FROM \"StatusPageIncidentCategory\" c JOIN \"IncidentLabel\" il ON il.\"labelId\" = c.\"labelId\" WHERE c.\"deletedAt\" IS NULL AND c.\"projectId\" = t0.\"projectId\" AND il.\"incidentId\" = t0.\"_id\" AND c.\"statusPageId\" = ");
            query.push_bind(*status_page_id);
            if let Some(category_id) = category_id {
                query.push(" AND c.\"_id\" = ");
                query.push_bind(*category_id);
            }
            query.push(")");
        }
        Filter::IncidentScope {
            status_page_id,
            only_show_scoped,
        } => {
            if *only_show_scoped {
                query.push(
                    " AND t0.\"isScopedToStatusPages\" = TRUE AND EXISTS (SELECT 1 FROM \"IncidentStatusPage\" sp WHERE sp.\"incidentId\" = t0.\"_id\" AND sp.\"statusPageId\" = ",
                );
                query.push_bind(*status_page_id);
                query.push(")");
            } else {
                query.push(
                    " AND (t0.\"isScopedToStatusPages\" = FALSE OR EXISTS (SELECT 1 FROM \"IncidentStatusPage\" sp WHERE sp.\"incidentId\" = t0.\"_id\" AND sp.\"statusPageId\" = ",
                );
                query.push_bind(*status_page_id);
                query.push("))");
            }
        }
    }
}

#[cfg(test)]
mod category_tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn monitorless_reach_requires_explicit_scope_and_no_monitors() {
        let mut query = QueryBuilder::<Postgres>::new("SELECT 1 WHERE TRUE");
        push_filter(
            &mut query,
            &Filter::IncidentReach {
                status_page_id: Uuid::nil(),
                monitor_ids: Vec::new(),
            },
        );
        let sql = query.sql();
        let sql = sql.as_str();
        assert!(sql.contains("ANY($1)"));
        assert!(sql.contains("t0.\"isScopedToStatusPages\" = TRUE AND NOT EXISTS"));
        assert!(sql.contains("sp.\"statusPageId\" = $2"));
    }

    #[test]
    fn category_and_uncategorized_queries_are_page_and_project_scoped() {
        for selected in [None, Some(Uuid::from_u128(1))] {
            let mut query = QueryBuilder::<Postgres>::new("SELECT 1 WHERE TRUE");
            push_filter(
                &mut query,
                &Filter::IncidentCategory {
                    status_page_id: Uuid::nil(),
                    category_id: selected,
                },
            );
            let sql = query.sql();
            let sql = sql.as_str();
            assert!(sql.contains("c.\"deletedAt\" IS NULL"));
            assert!(sql.contains("c.\"projectId\" = t0.\"projectId\""));
            assert!(sql.contains("c.\"statusPageId\" = $1"));
            assert_eq!(sql.contains("AND NOT EXISTS"), selected.is_none());
            assert_eq!(sql.contains("c.\"_id\" = $2"), selected.is_some());
        }
    }
}
