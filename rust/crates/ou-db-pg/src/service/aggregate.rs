//! What the rows a caller may read add up to, worked out by PostgreSQL (Node's
//! `DatabaseService.aggregateBy`): a page's numbers without its rows.

use super::{narrowed, FindExecRequest, PgRow, PgService};
use crate::hooks::CountBy;
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{
    compile_branches_where, quote_ident, quote_table_ident, CompiledSql, ParamBinder,
    ScopedQueryBranch, SelectPlan,
};
use crate::record_memory::RecordMemory;
use crate::record_privacy::{service_narrowing, ServiceRequest};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};

/// SQL over the table, called `t0`, and the name of its value in the answer. The SQL is the
/// server's own: nothing a request says may be in it.
pub type NamedSql<'a> = (&'a str, &'a str);

/// A grouped read.
#[derive(Debug, Clone)]
pub struct AggregateBy<'a> {
    /// The rows it is of, within those the caller may read.
    pub query: Map<String, Value>,
    /// What they are grouped by; one group of them all when nothing is named.
    pub group_by: &'a [NamedSql<'a>],
    /// What each group adds up to.
    pub select: &'a [NamedSql<'a>],
    /// The names the groups are ordered by, ascending.
    pub order_by: &'a [&'a str],
    /// How many of the groups, the first ones in that order; every one when nothing is said.
    pub limit: Option<u32>,
    /// Who asks.
    pub props: InteractionProps,
}

fn compile(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    by: &AggregateBy<'_>,
    props: &InteractionProps,
) -> Result<CompiledSql, DbError> {
    let mut binder = ParamBinder::new();
    let from = quote_table_ident(table.table_name)?;
    let rows = compile_branches_where(table, "t0", branches, props, false, &mut binder)?;
    let columns = by
        .group_by
        .iter()
        .chain(by.select)
        .map(|(sql, name)| Ok(format!("{sql} AS {}", quote_ident(name)?)))
        .collect::<Result<Vec<_>, DbError>>()?;
    let mut sql = format!("SELECT {} FROM {from} t0 WHERE {rows}", columns.join(", "));
    if !by.group_by.is_empty() {
        let places: Vec<String> = (1..=by.group_by.len()).map(|n| n.to_string()).collect();
        sql.push_str(&format!(" GROUP BY {}", places.join(", ")));
    }
    if !by.order_by.is_empty() {
        let names = by
            .order_by
            .iter()
            .map(|name| quote_ident(name))
            .collect::<Result<Vec<_>, DbError>>()?;
        sql.push_str(&format!(" ORDER BY {}", names.join(", ")));
    }
    if let Some(limit) = by.limit {
        sql.push_str(&format!(" LIMIT {limit}"));
    }
    Ok(CompiledSql {
        sql,
        params: binder.into_params(),
    })
}

impl PgService {
    /// The groups of the rows a count of `by.query` counts for the caller: every one of them, or
    /// the first `by.limit`, however many rows they are of.
    pub async fn aggregate_by(
        &self,
        table: &'static PgTableDescriptor,
        by: AggregateBy<'_>,
    ) -> Result<Vec<PgRow>, DbError> {
        let mut count_by = CountBy::new(by.query.clone(), by.props.clone());
        let privacy = service_narrowing(table.table_name, &count_by.props, ServiceRequest::Count);
        count_by.narrowed_by.extend(privacy);
        let count_by = self.count_as_hooks_leave_it(table, count_by).await?;
        let props = &count_by.props;
        let checked = self.config.rbac.check_query_permissions(
            table,
            &count_by.query,
            None,
            None,
            props,
            DatabaseRequestType::Read,
            None,
        )?;
        let branches = narrowed(checked.branches, &count_by.narrowed_by);
        let compiled = compile(table, &branches, &by, props)?;
        let use_read_replica = self.should_use_replica(props, table.table_name, true).await;
        self.executor
            .find(&FindExecRequest {
                table,
                compiled,
                branches,
                select_plan: SelectPlan {
                    select_map: Map::new(),
                    scalar_columns: Vec::new(),
                    m2o_relations: Vec::new(),
                    m2m_relations: Vec::new(),
                    retired_columns: Vec::new(),
                },
                sort_items: Vec::new(),
                skip: 0,
                limit: u32::MAX,
                props: props.clone(),
                include_deleted: false,
                use_read_replica,
                memory: RecordMemory::of(props, u32::MAX),
            })
            .await
    }
}
