//! The permission rows of a team, an API key or a custom role as a change of them was weighed.
//!
//! Who may change such a row, or delete one that blocks something, is told from what it gives
//! ([`crate::grant_ceiling`]). Two changes at the same moment are each weighed with the row as it
//! was before either: one writes a permission that its author holds for a label, the other takes
//! the label off, and together they give what neither could. So each reads its rows again in the
//! transaction that writes them, which has them to itself from there on, and is refused when one
//! is no longer what it was weighed as.

use crate::hooks::create_limit::CreateLimit;
use crate::hooks::{DeleteBy, UpdateBy};
use crate::metadata::{find_relation, join_table_columns};
use crate::props::{DbError, InteractionProps};
use crate::reads_with_delete::ReadsWithDelete;
use crate::relation_id;
use crate::service::{PgRow, PostgresErrorTranslator};
use async_trait::async_trait;
use ou_schema_ir::PgTableDescriptor;
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

/// What the author of a change is told whose row was changed since it was weighed.
pub const CHANGED_MEANWHILE_MESSAGE: &str =
    "This permission was changed in the meantime. Load it again and try once more.";

/// What a row gives beside its labels, of which each table has the columns it needs.
const COLUMNS: [&str; 3] = ["permission", "scope", "isBlockPermission"];

/// What a row gives.
#[derive(Debug, PartialEq, Eq)]
struct Given {
    columns: [Value; 3],
    labels: BTreeSet<Uuid>,
}

impl Given {
    fn of(row: &PgRow, labels: BTreeSet<Uuid>) -> Self {
        Self {
            columns: COLUMNS.map(|column| row.get(column).cloned().unwrap_or_default()),
            labels,
        }
    }
}

/// Rows of one table, as a hook read them with their labels.
#[derive(Debug)]
struct WeighedPermissions {
    table: &'static PgTableDescriptor,
    rows: BTreeMap<Uuid, Given>,
    lock_key: String,
}

impl WeighedPermissions {
    fn new<'a>(
        table: &'static PgTableDescriptor,
        rows: impl IntoIterator<Item = &'a PgRow>,
    ) -> Self {
        let uuid = |value: &Value| Uuid::parse_str(&relation_id::read(value)?).ok();
        let given = rows.into_iter().filter_map(|row| {
            let labels = row.get("labels").and_then(Value::as_array);
            let labels = labels.into_iter().flatten().filter_map(uuid).collect();
            Some((row.get("_id").and_then(uuid)?, Given::of(row, labels)))
        });
        Self {
            table,
            rows: given.collect(),
            lock_key: format!("weighed-permissions:{}", table.table_name),
        }
    }

    fn ids(&self) -> Vec<Uuid> {
        self.rows.keys().copied().collect()
    }

    fn failed(&self, error: &sqlx::Error) -> DbError {
        PostgresErrorTranslator::translate_sqlx(error, Some(self.table.table_name))
    }

    /// The rows as they are now.
    fn statement(&self) -> Result<String, DbError> {
        let table = self.table.table_name;
        let labels = find_relation(self.table, "labels");
        let Some((labels, links)) = labels.and_then(|labels| Some((labels, labels.join_table?)))
        else {
            return Err(DbError::Database(format!("{table} has no labels.")));
        };
        let (row, label) = join_table_columns(self.table, labels);
        Ok(format!(
            r#"SELECT t."_id", to_jsonb(t), ARRAY(
                   SELECT l."_id" FROM "{links}" k
                   JOIN "Label" l ON l."_id" = k."{label}" AND l."deletedAt" IS NULL
                   WHERE k."{row}" = t."_id"
               )
               FROM "{table}" t WHERE t."_id" = ANY($1) AND t."deletedAt" IS NULL"#
        ))
    }
}

#[async_trait]
impl CreateLimit for WeighedPermissions {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    /// Keeps every other change from the rows, one that is not weighed too.
    async fn lock(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let table = self.table.table_name;
        sqlx::query(AssertSqlSafe(format!(
            r#"SELECT 1 FROM "{table}" WHERE "_id" = ANY($1) ORDER BY "_id" FOR UPDATE"#
        )))
        .bind(self.ids())
        .execute(connection)
        .await
        .map_err(|error| self.failed(&error))?;
        Ok(())
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let stored: Vec<(Uuid, Json<PgRow>, Vec<Uuid>)> =
            sqlx::query_as(AssertSqlSafe(self.statement()?))
                .bind(self.ids())
                .fetch_all(connection)
                .await
                .map_err(|error| self.failed(&error))?;
        let is_as_weighed = stored.into_iter().all(|(id, Json(row), labels)| {
            self.rows.get(&id) == Some(&Given::of(&row, labels.into_iter().collect()))
        });
        if is_as_weighed {
            return Ok(());
        }
        Err(DbError::BadData(CHANGED_MEANWHILE_MESSAGE.to_string()))
    }
}

#[async_trait]
impl ReadsWithDelete for WeighedPermissions {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        self.lock(connection).await?;
        self.check(connection).await
    }

    async fn after(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
    }
}

/// Whether what `props` change was weighed: nothing of OneUptime's own and of a master admin is.
fn is_weighed(props: &InteractionProps) -> bool {
    !props.is_root && !props.is_master_admin
}

/// Holds `update_by` to `rows` of `table`, the ones it writes, as they were weighed.
pub fn hold_update(table: &'static PgTableDescriptor, rows: &[PgRow], update_by: &mut UpdateBy) {
    if !is_weighed(&update_by.props) {
        return;
    }
    for row in rows {
        let weighed = WeighedPermissions::new(table, [row]);
        if let Some(id) = weighed.rows.keys().next().copied() {
            let limits = update_by.limits.entry(id).or_default();
            limits.push(Arc::new(weighed));
        }
    }
}

/// Holds `delete_by` to `rows` of `table`, the ones it deletes, as they were weighed: one that
/// gave something may block something by now.
pub fn hold_delete(table: &'static PgTableDescriptor, rows: &[PgRow], delete_by: &mut DeleteBy) {
    if is_weighed(&delete_by.props) && !rows.is_empty() {
        let weighed = WeighedPermissions::new(table, rows);
        delete_by.reads.push(Arc::new(weighed));
    }
}
