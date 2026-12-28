//! A limit on how many rows of a kind there may be, decided with the `INSERT` (Node's
//! `CreateLimit`, `ProjectLimitLock` and `ProjectCountLimit`).
//!
//! Creates made at the same moment each count before any of the others has written: all see
//! room, and all are added. So a create held to a limit is asked again in the transaction that
//! writes its row, which takes the limit's lock first. Every create held to the same limit waits
//! there, and counts what the ones before it have left. The lock goes with the transaction, so a
//! refused or failed create never keeps it. What is read under it is read through the
//! transaction's own connection: with every connection of the pool held by a create that waits
//! for the lock, another one might never come.

use crate::hooks::{CreateBy, HookContext};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{compile_capped_count, CompiledSql};
use crate::rbac::RbacEngine;
use crate::service::{bind_sqlx_params, PostgresErrorTranslator};
use async_trait::async_trait;
use ou_schema_ir::{PgTableDescriptor, PgTotalItemsByDescriptor};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgConnection, Row as _};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// What a create is decided by together with its `INSERT`, or an update with its `UPDATE`.
#[async_trait]
pub trait CreateLimit: fmt::Debug + Send + Sync {
    /// The lock it is decided under: creates whose limits name the same lock are decided one
    /// after another.
    fn lock_key(&self) -> &str;

    /// Takes the lock until the transaction `connection` is in ends: for this create alone,
    /// unless the limit takes it otherwise.
    async fn lock(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(self.lock_key())
            .execute(connection)
            .await
            .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, None))?;
        Ok(())
    }

    /// Refuses the create when there is no room for its row, reading through `connection`. What
    /// it writes there is written together with the row, or not at all.
    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError>;
}

/// The lock of the limit `name` in a project (Node's `ProjectLimitLock.getLockKey`).
pub fn project_lock_key(name: &str, project_id: Uuid) -> String {
    format!("project-limit:{name}:{project_id}")
}

/// Takes the lock of each of `limits` in the transaction `connection` is in, and asks the limit.
/// The locks are always taken in one order, so no two creates wait for each other in a circle.
pub async fn decide(
    limits: &[Arc<dyn CreateLimit>],
    connection: &mut PgConnection,
) -> Result<(), DbError> {
    let mut in_order: Vec<&dyn CreateLimit> = limits.iter().map(AsRef::as_ref).collect();
    in_order.sort_by(|one, other| one.lock_key().cmp(other.lock_key()));
    for limit in in_order {
        limit.lock(connection).await?;
        limit.check(connection).await?;
    }
    Ok(())
}

/// At most so many rows of a kind in a project: a plan's status pages, their subscribers, its
/// dashboards.
#[derive(Debug, Clone)]
pub struct ProjectCountLimit {
    lock_key: String,
    table: &'static PgTableDescriptor,
    counted: Map<String, Value>,
    allowed: u64,
    refusal: &'static str,
}

impl ProjectCountLimit {
    /// The limit `name` of the project `project_id`: it has at most `allowed` rows of `table`,
    /// and a create past that is refused in `refusal`'s words.
    pub fn new(
        name: &str,
        project_id: Uuid,
        table: &'static PgTableDescriptor,
        allowed: u64,
        refusal: &'static str,
    ) -> Self {
        let project = Value::String(project_id.to_string());
        Self {
            lock_key: project_lock_key(name, project_id),
            table,
            counted: Map::from_iter([("projectId".to_string(), project)]),
            allowed,
            refusal,
        }
    }

    /// The same, of those rows alone whose `column` is `value`: a policy's escalation rules.
    #[must_use]
    pub fn among(mut self, column: &str, value: Value) -> Self {
        self.counted.insert(column.to_string(), value);
        self
    }

    /// Holds `create_by` to it: refused now when there is no room, before anything is prepared
    /// for it, and asked again with its `INSERT`.
    pub async fn hold(self, ctx: HookContext<'_>, create_by: &mut CreateBy) -> Result<(), DbError> {
        let root = InteractionProps::root_no_hooks();
        let found = ctx
            .service
            .count_by(self.table, self.counted.clone(), None, &root, false)
            .await?;
        self.refuse_when_reached(found.count)?;
        create_by.limits.push(Arc::new(self));
        Ok(())
    }

    fn refuse_when_reached(&self, count: u64) -> Result<(), DbError> {
        if count < self.allowed {
            return Ok(());
        }
        Err(DbError::BadData(self.refusal.to_string()))
    }

    /// The count, as the service compiles one of its own.
    fn statement(&self) -> Result<CompiledSql, DbError> {
        let root = InteractionProps::root_no_hooks();
        let found = RbacEngine::new().check_query_permissions(
            self.table,
            &self.counted,
            None,
            None,
            &root,
            DatabaseRequestType::Read,
            None,
        )?;
        compile_capped_count(self.table, &found.branches, None, &root, false)
    }
}

#[async_trait]
impl CreateLimit for ProjectCountLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let CompiledSql { sql, params } = self.statement()?;
        let count: i64 = bind_sqlx_params(sqlx::query(AssertSqlSafe(sql.as_str())), &params)
            .fetch_one(connection)
            .await
            .and_then(|row| row.try_get("count"))
            .map_err(|error| {
                PostgresErrorTranslator::translate_sqlx(&error, Some(self.table.table_name))
            })?;
        self.refuse_when_reached(count.unsigned_abs())
    }
}

/// At most `max_count` non-deleted rows of `table` per value of `column` (`@TotalItemsBy`),
/// enforced atomically with the `INSERT` under a transaction-scoped advisory lock so concurrent
/// creates for the same parent/scope value cannot exceed the limit.
#[derive(Debug, Clone)]
pub struct TotalItemsByLimit {
    lock_key: String,
    table: &'static PgTableDescriptor,
    counted: Map<String, Value>,
    max_count: u64,
    error_message: &'static str,
}

impl TotalItemsByLimit {
    /// Builds a `@TotalItemsBy` limit for `table` and `spec` scoped to `value`.
    pub fn new(
        table: &'static PgTableDescriptor,
        spec: PgTotalItemsByDescriptor,
        value: Value,
    ) -> Self {
        let key_value = match &value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let lock_key = format!(
            "total-items-by:{}:{}:{}",
            table.table_name, spec.column, key_value
        );
        Self {
            lock_key,
            table,
            counted: Map::from_iter([(spec.column.to_string(), value)]),
            max_count: spec.max_count,
            error_message: spec.error_message,
        }
    }

    /// Checks the current count before preparing the insert and attaches the transactional lock
    /// check to `create_by.limits` so concurrent creates are serialized and re-checked atomically
    /// with the `INSERT`.
    pub async fn hold(
        self,
        service: &crate::service::PgService,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let root = InteractionProps::root_no_hooks();
        let found = service
            .count_by(self.table, self.counted.clone(), None, &root, false)
            .await?;
        self.refuse_when_reached(found.count)?;
        create_by.limits.push(Arc::new(self));
        Ok(())
    }

    fn refuse_when_reached(&self, count: u64) -> Result<(), DbError> {
        if count < self.max_count {
            return Ok(());
        }
        Err(DbError::BadData(self.error_message.to_string()))
    }

    fn statement(&self) -> Result<CompiledSql, DbError> {
        let root = InteractionProps::root_no_hooks();
        let found = RbacEngine::new().check_query_permissions(
            self.table,
            &self.counted,
            None,
            None,
            &root,
            DatabaseRequestType::Read,
            None,
        )?;
        compile_capped_count(
            self.table,
            &found.branches,
            Some(self.max_count),
            &root,
            false,
        )
    }
}

#[async_trait]
impl CreateLimit for TotalItemsByLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let CompiledSql { sql, params } = self.statement()?;
        let count: i64 = bind_sqlx_params(sqlx::query(AssertSqlSafe(sql.as_str())), &params)
            .fetch_one(connection)
            .await
            .and_then(|row| row.try_get("count"))
            .map_err(|error| {
                PostgresErrorTranslator::translate_sqlx(&error, Some(self.table.table_name))
            })?;
        self.refuse_when_reached(count.unsigned_abs())
    }
}
