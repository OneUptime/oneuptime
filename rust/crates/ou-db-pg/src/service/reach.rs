//! Which records of a table a caller reaches, for what reads or changes them with a statement of
//! its own: the ones that the table's list finds for them. Such a statement keeps to the project
//! itself.

use super::executor::{database_error, push_compiled};
use super::{unhooked_root, PgService};
use crate::hooks::FindBy;
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{compile_branches_where, CompiledSql, ParamBinder};
use crate::rbac::RbacEngine;
use crate::record_privacy::{service_narrowing, ServiceRequest};
use crate::{operational_wildcard_for, ScopePredicate, ScopedQueryBranch};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::{Postgres, QueryBuilder};
use std::collections::HashSet;
use uuid::Uuid;

/// How many records are asked about by their ids at a time.
const IDS_AT_ONCE: u32 = 1_000;

/// What a caller's read of a table is held to, for a statement that reads many rows of it itself:
/// a row that meets it is one that the table's list finds for them.
#[derive(Debug, Clone)]
pub struct ReadCondition {
    table: &'static PgTableDescriptor,
    branches: Vec<ScopedQueryBranch>,
    props: InteractionProps,
}

impl ReadCondition {
    /// Adds the condition to `statement`, on the row it names `alias`. Which deleted rows it
    /// reads stays the statement's own to say.
    pub fn push(&self, statement: &mut QueryBuilder<Postgres>, alias: &str) -> Result<(), DbError> {
        let mut binder = ParamBinder::new();
        let (table, branches, props) = (self.table, &self.branches, &self.props);
        let sql = compile_branches_where(table, alias, branches, props, true, &mut binder)?;
        let condition = CompiledSql {
            sql: format!("({sql})"),
            params: binder.into_params(),
        };
        push_compiled(statement, &condition)
    }
}

impl PgService {
    /// The condition under which the caller reads a record of `table`; `None` where they read
    /// every one of the project. Refused when they may read none. It takes no read to tell. A part
    /// of a private record, such as a note on it, is read as the record is.
    pub fn read_condition(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
    ) -> Result<Option<ReadCondition>, DbError> {
        let scope = self.scope_of_read(table, props)?;
        let privacy = service_narrowing(table.table_name, props, ServiceRequest::Find);
        if scope.is_none() && privacy.is_empty() {
            return Ok(None);
        }
        let mut branches = scope.unwrap_or_else(|| {
            vec![ScopedQueryBranch {
                query: Map::new(),
                scope_predicates: Vec::new(),
            }]
        });
        for branch in &mut branches {
            for condition in &privacy {
                if !branch.scope_predicates.contains(condition) {
                    branch.scope_predicates.push(condition.clone());
                }
            }
        }
        Ok(Some(ReadCondition {
            table,
            branches,
            props: props.clone(),
        }))
    }

    /// Whether the caller would read a record of `table` that holds `values`: its project's id,
    /// and the id of the record it is a part of. There need not be one, so who may read the notes
    /// of a record is told also where it has none. Refused when they may read none of the table.
    pub async fn would_read(
        &self,
        table: &'static PgTableDescriptor,
        values: &Value,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let Some(condition) = self.read_condition(table, props)? else {
            return Ok(true);
        };
        let pool = self.primary_pool().ok_or_else(|| {
            database_error("Who may read a part of a record is asked of PostgreSQL.")
        })?;
        let mut asked: QueryBuilder<Postgres> = QueryBuilder::new(format!(
            r#"SELECT EXISTS (SELECT 1 FROM jsonb_populate_record(NULL::"{}", "#,
            table.table_name
        ));
        asked.push_bind(values).push(") AS asked WHERE ");
        condition.push(&mut asked, "asked")?;
        asked.push(")");
        let is_read = asked.build_query_scalar().fetch_one(pool).await;
        is_read.map_err(database_error)
    }

    /// The ids of the project's records of `table` that the caller reads; `None` for every one,
    /// of which none is read then.
    pub async fn ids_read(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
    ) -> Result<Option<Vec<Uuid>>, DbError> {
        if self.reads_every_record(table, props)? {
            return Ok(None);
        }
        let mut read = Vec::new();
        let mut last: Option<Uuid> = None;
        loop {
            let query = match last {
                Some(last) => id_that(json!({ "_type": "GreaterThan", "value": last.to_string() })),
                None => Map::new(),
            };
            let mut page = FindBy::new(query, props.clone());
            page.sort = Some(id_that(json!("ASC")));
            let page = self.ids_found(table, page).await?;
            last = page.iter().max().copied();
            let is_the_last_one = page.len() < LIMIT_MAX as usize;
            read.extend(page);
            if is_the_last_one {
                return Ok(Some(read));
            }
        }
    }

    /// Those of the project's records `ids` of `table` that the caller reads, in their order. For
    /// whoever reads every record of it that is all of them, and none is read.
    pub async fn ids_read_among(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
    ) -> Result<Vec<Uuid>, DbError> {
        if self.reads_every_record(table, props)? {
            return Ok(ids.to_vec());
        }
        self.ids_found_among(table, ids, props, Vec::new()).await
    }

    /// Those of the project's records `ids` of `table` that an action asking for `permissions` of
    /// its own reaches, in their order: by the caller's grants of those permissions, and by their
    /// read of the table where they hold one. Who holds none is held to the blocks on reading it.
    pub async fn ids_reached_by(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
        permissions: &[&str],
    ) -> Result<Vec<Uuid>, DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(ids.to_vec());
        }
        let read = DatabaseRequestType::Read;
        let readers = RbacEngine::table_permissions(table, read);
        let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        if held.find_table_wide_block(readers).is_some() {
            return Ok(Vec::new());
        }
        let mut reach = self.rbac().reach_of_grants(table, props, permissions);
        if held.is_granted_any(readers, operational_wildcard_for(table, read)) {
            if reach.is_empty() && self.reads_every_record(table, props)? {
                return Ok(ids.to_vec());
            }
            return self.ids_found_among(table, ids, props, reach).await;
        }
        reach.extend(RbacEngine::own_record_scope_predicates(
            table, props, read, &held,
        ));
        if reach.is_empty() {
            return Ok(ids.to_vec());
        }
        let server = InteractionProps {
            tenant_id: props.tenant_id.clone(),
            ..unhooked_root()
        };
        self.ids_found_among(table, ids, &server, reach).await
    }

    /// Those of `ids` that `reader` finds in their project, of what `narrowed_by` leaves.
    async fn ids_found_among(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        reader: &InteractionProps,
        narrowed_by: Vec<ScopePredicate>,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut found = HashSet::new();
        for some in ids.chunks(IDS_AT_ONCE as usize) {
            let some: Vec<String> = some.iter().map(Uuid::to_string).collect();
            let mut query = id_that(json!({ "_type": "Includes", "value": some }));
            if let (Some(column), Some(project)) = (table.tenant_column, &reader.tenant_id) {
                query.insert(column.to_string(), json!(project));
            }
            let mut find = FindBy::new(query, reader.clone());
            find.limit = IDS_AT_ONCE;
            find.narrowed_by.clone_from(&narrowed_by);
            found.extend(self.ids_found(table, find).await?);
        }
        let reached = ids.iter().copied().filter(|id| found.contains(id));
        Ok(reached.collect())
    }
}

/// `value` for the column `_id`: what a query asks of it, or how a read is sorted by it.
fn id_that(value: Value) -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), value)])
}
