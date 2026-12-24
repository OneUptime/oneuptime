//! A renamed custom field takes along what is known by its name.

use super::{saved_views, CustomFieldKind, MONITOR_FIELDS};
use crate::wave4_defaults_and_checks::rename_copied_monitor_field;
use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgConnection};
use uuid::Uuid;

/// Why a field was not renamed when its values could not be moved.
const NOT_RENAMED: &str = "The field still has its old name: the values your records have for it could not be moved to the new one. Nothing was changed. Please try again.";

/// A field's old and new name, in its project.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Renamed<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) from: &'a str,
    pub(crate) to: &'a str,
}

/// What changes with the name of a field of this kind.
#[derive(Debug)]
pub(super) struct Rename(pub(super) &'static CustomFieldKind);

#[async_trait]
impl WritesWithRecord for Rename {
    fn columns(&self) -> &'static [&'static str] {
        &["projectId", "name"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let (Some(project_id), Some(from), Some(to)) =
            (project_of(after), name_of(before), name_of(after))
        else {
            return Ok(());
        };
        if from == to {
            return Ok(());
        }
        let renamed = Renamed {
            project_id,
            from,
            to,
        };
        self.move_all(connection, renamed).await.map_err(|error| {
            tracing::error!(%error, fields = self.0.fields, "a renamed custom field's values were not moved");
            DbError::ServiceUnavailable(NOT_RENAMED.to_string())
        })
    }
}

impl Rename {
    async fn move_all(
        &self,
        connection: &mut PgConnection,
        renamed: Renamed<'_>,
    ) -> Result<(), sqlx::Error> {
        for table in self.0.values {
            move_values(connection, table, renamed).await?;
        }
        if self.0.fields == MONITOR_FIELDS {
            rename_copied_monitor_field(connection, renamed).await?;
        }
        saved_views::rename_field(connection, self.0.lists, renamed).await
    }
}

/// The project of a field.
fn project_of(field: &PgRow) -> Option<Uuid> {
    Uuid::parse_str(field.get("projectId")?.as_str()?).ok()
}

/// The name a field has, if it has one.
fn name_of(field: &PgRow) -> Option<&str> {
    let name = field.get("name").and_then(Value::as_str)?;
    (!name.trim().is_empty()).then_some(name)
}

/// Moves the field's value to its new name in every row of `table`, deleted ones too. What a row
/// had under the new name is another field's, deleted since: it goes, and does not show as this
/// field's. No row counts as changed by anyone.
async fn move_values(
    connection: &mut PgConnection,
    table: &str,
    renamed: Renamed<'_>,
) -> Result<(), sqlx::Error> {
    let update = format!(
        r#"UPDATE "{table}" SET "customFields" = CASE
             WHEN "customFields" ? $2::text
             THEN ("customFields" - $2::text)
                  || jsonb_build_object($3::text, "customFields" -> $2::text)
             ELSE "customFields" - $3::text END
           WHERE "projectId" = $1 AND jsonb_typeof("customFields") = 'object'
             AND ("customFields" ? $2::text OR "customFields" ? $3::text)"#
    );
    sqlx::query(AssertSqlSafe(update))
        .bind(renamed.project_id)
        .bind(renamed.from)
        .bind(renamed.to)
        .execute(connection)
        .await
        .map(|_| ())
}
