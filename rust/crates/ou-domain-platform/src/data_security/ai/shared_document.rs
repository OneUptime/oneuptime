//! The documents OneUptime AI and people write parts of: a data store's impact assessment and
//! the drafts of its record of processing, and a project's audit evidence. Each change is made to
//! the document as it is right before it is written, once a model has answered, and is written
//! only while the document still is that: what somebody else wrote in the meantime is read again,
//! and stays.

use ou_db_pg::DbError;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// How often a change is made anew when its document changed between the read and the write.
pub(super) const MAX_WRITES: usize = 5;

/// A document both write parts of.
#[derive(Debug, Clone, Copy)]
pub(super) enum SharedDocument {
    /// A data store's impact assessment.
    ImpactAssessment,
    /// The drafts of a data store's record of processing.
    RecordDrafts,
    /// A project's audit evidence.
    AuditEvidence,
}

impl SharedDocument {
    /// Its table and its column.
    fn place(self) -> (&'static str, &'static str) {
        match self {
            Self::ImpactAssessment => ("DataStore", "impactAssessment"),
            Self::RecordDrafts => ("DataStore", "recordDrafts"),
            Self::AuditEvidence => ("DataSecuritySetting", "auditEvidence"),
        }
    }

    /// Writes `next` to the record `id` where the document still is what `was` read. Whether it
    /// did.
    pub(super) async fn write_where_unchanged(
        self,
        pool: &PgPool,
        id: Uuid,
        was: Option<&Value>,
        next: Option<&Value>,
    ) -> Result<bool, DbError> {
        let (table, column) = self.place();
        let sql = format!(
            r#"UPDATE "{table}" SET "{column}" = $2, "updatedAt" = now()
                WHERE "_id" = $1 AND "deletedAt" IS NULL
                  AND COALESCE("{column}", 'null'::jsonb) = COALESCE($3::jsonb, 'null'::jsonb)"#
        );
        let written = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(next)
            .bind(was)
            .execute(pool)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(written.rows_affected() > 0)
    }
}

/// Why nothing was written of a change whose document changed each time it was made.
pub(super) fn kept_changing() -> DbError {
    DbError::BadData(
        "Someone else kept changing this while it was being saved, so nothing was saved. Try again in a moment."
            .to_string(),
    )
}
