//! A name that a project requires to be unique, held from the check that finds it free to the
//! write that gives it to a record (Node's `UniqueNameHold`). Two writes that look for one name
//! at the same moment both find it free. So each looks for it once more in the transaction that
//! writes its record, under a lock that every write of that name takes: one of them gets it.

use super::*;
use crate::hooks::create_limit::CreateLimit;
use crate::props::TakenBy;
use crate::unique_constraints::{name_key_sql, required_name_taken_refusal};
use async_trait::async_trait;
use sqlx::{AssertSqlSafe, PgConnection};

/// A name that a write gives a record of a kind, in a project that requires unique names.
#[derive(Debug, Clone)]
pub(super) struct RequiredName {
    pub(super) table: &'static PgTableDescriptor,
    pub(super) column: &'static str,
    pub(super) project_id: Uuid,
    pub(super) name: String,
    /// The record that is renamed to it, whose own name is no other's. None for a new record.
    pub(super) renamed: Option<Uuid>,
    /// The name OneUptime picked for the person, before it was numbered. None for one that is
    /// refused when it is taken.
    pub(super) numbered_from: Option<Value>,
    lock_key: String,
}

/// The record that has a name a project holds unique (`RequiredUniqueNames.findHolder`).
pub(super) struct NameHolder {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) is_archived: bool,
}

impl RequiredName {
    /// `name`, in `column` of a record of `table` in the project. None when there can be no such
    /// project.
    pub(super) fn new(
        table: &'static PgTableDescriptor,
        column: &'static str,
        project_id: &str,
        name: String,
        renamed: Option<Uuid>,
    ) -> Option<Self> {
        let project_id = Uuid::parse_str(project_id.trim()).ok()?;
        Some(Self {
            table,
            column,
            project_id,
            name,
            renamed,
            numbered_from: None,
            lock_key: format!("required-name:{}:{project_id}:", table.table_name),
        })
    }

    /// What the write of the record is decided by.
    pub(super) fn as_limit(&self) -> Arc<dyn CreateLimit> {
        Arc::new(self.clone())
    }

    /// The other record of the kind in the project that has the name, one in service before an
    /// archived one (`RequiredUniqueNames.findHolder`).
    pub(super) async fn holder(
        &self,
        database: impl sqlx::PgExecutor<'_>,
    ) -> Result<Option<NameHolder>, DbError> {
        let table = quote_table_ident(self.table.table_name)?;
        let column = quote_ident(self.column)?;
        let archived = if find_column(self.table, "isArchived").is_some() {
            r#"COALESCE("isArchived", false)"#
        } else {
            "false"
        };
        let sql = format!(
            r#"SELECT {archived}, "_id"::text, {column}::text FROM {table}
               WHERE "projectId" = $1 AND {key} = {wanted}
                 AND ($3::uuid IS NULL OR "_id" <> $3) AND "deletedAt" IS NULL
               ORDER BY 1 ASC, "createdAt" ASC LIMIT 1"#,
            key = name_key_sql(&format!("{column}::text")),
            wanted = name_key_sql("$2::text"),
        );
        let row = sqlx::query_as::<_, (bool, String, String)>(AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(&self.name)
            .bind(self.renamed)
            .fetch_optional(database)
            .await
            .map_err(database_error)?;
        Ok(row.map(|(is_archived, id, name)| NameHolder {
            id: Some(id),
            name,
            is_archived,
        }))
    }

    /// Why the name is refused, which the record `taken_by` has as `name`.
    pub(super) fn refusal(&self, name: &str, taken_by: TakenBy) -> DbError {
        let kind = match self.table.singular_name {
            "" => self.table.table_name,
            singular => singular,
        };
        DbError::NameTaken {
            message: required_name_taken_refusal(kind, name, taken_by.is_archived),
            key_columns: vec![self.column.to_string()],
            constraint: None,
            taken_by: Some(Box::new(taken_by)),
        }
    }
}

#[async_trait]
impl CreateLimit for RequiredName {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    /// By the name as its index holds it, so the lock and the search agree on what is one name.
    async fn lock(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let sql = format!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text || {}, 0))",
            name_key_sql("$2::text")
        );
        sqlx::query(AssertSqlSafe(sql))
            .bind(&self.lock_key)
            .bind(&self.name)
            .execute(connection)
            .await
            .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, None))?;
        Ok(())
    }

    /// Does not say which record has the name: whether the caller may read that one is asked
    /// outside the transaction ([`PgService::word_lost_name`]).
    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        match self.holder(connection).await? {
            Some(NameHolder { is_archived, .. }) => {
                let taken_by = TakenBy {
                    is_archived,
                    id: None,
                };
                Err(self.refusal(&self.name, taken_by))
            }
            None => Ok(()),
        }
    }
}
