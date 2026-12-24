//! Stored files, and the images of status pages and public dashboards, read for the answer that
//! sends them.

use crate::dashboards_integrations::map_db_error;
use crate::pg_store::{failed, id_of, id_text, PgPlatformStore};
use crate::state::{ImageOwner, StoreResult, StoredFile};
use ou_db_pg::stored_files::{hold_for_files, size_of_files, COPIES_WHILE_SENT};
use sqlx::Row as _;
use uuid::Uuid;

/// A status page's images: the column that names each, and what its route calls it.
const STATUS_PAGE_IMAGES: [(&str, &str); 4] = [
    ("faviconFileId", "favicon"),
    ("logoFileId", "logo"),
    ("darkThemeLogoFileId", "dark-theme-logo"),
    ("coverImageFileId", "cover-image"),
];

/// A public dashboard's.
pub(crate) const DASHBOARD_IMAGES: [(&str, &str); 3] = [
    ("faviconFileId", "favicon"),
    ("logoFileId", "logo"),
    ("darkThemeLogoFileId", "dark-theme-logo"),
];

impl PgPlatformStore {
    pub(crate) async fn pg_get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        match id_of(file_id) {
            Some(id) => self.read_file(id).await,
            None => Ok(None),
        }
    }

    /// The file `id` with its bytes, once the request has memory to send them.
    async fn read_file(&self, id: Uuid) -> StoreResult<Option<StoredFile>> {
        let size = size_of_files(self.pool(), &[id]).await.map_err(failed)?;
        hold_for_files(size.saturating_mul(COPIES_WHILE_SENT)).map_err(map_db_error)?;
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "fileType", "file" FROM "File"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(StoredFile {
                id: id_text(&row, "_id")?,
                project_id: row
                    .try_get::<Option<Uuid>, _>("projectId")?
                    .map(|id| id.to_string()),
                name: row.try_get("name")?,
                file_type: row.try_get("fileType")?,
                bytes: row.try_get("file")?,
            })
        })
        .transpose()
        .map_err(failed)
    }

    /// The image `name` of a status page or a public dashboard. Only a file of the owner's own
    /// project is shown (`FileOwnership`).
    pub(crate) async fn pg_image_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        name: &str,
    ) -> StoreResult<Option<StoredFile>> {
        let (table, columns) = match owner {
            ImageOwner::StatusPage => ("StatusPage", STATUS_PAGE_IMAGES.as_slice()),
            ImageOwner::Dashboard => ("Dashboard", DASHBOARD_IMAGES.as_slice()),
        };
        let column = columns.iter().find(|(_, called)| *called == name);
        let (Some((column, _)), Some(owner_id)) = (column, id_of(owner_id)) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT f."_id" FROM "{table}" o
               JOIN "File" f ON f."_id" = o."{column}" AND f."projectId" = o."projectId"
                   AND f."deletedAt" IS NULL
               WHERE o."_id" = $1 AND o."deletedAt" IS NULL"#
        );
        let file: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(owner_id)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        match file {
            Some(id) => self.read_file(id).await,
            None => Ok(None),
        }
    }
}
