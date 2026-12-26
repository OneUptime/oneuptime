//! Stored files, and the images of status pages and public dashboards, read for the answer that
//! sends them.

use crate::dashboards_integrations::map_db_error;
use crate::pg_store::{failed, id_of, id_text, PgPlatformStore};
use crate::state::{ImageOwner, StoreResult, StoredFile};
use ou_db_pg::stored_files::{hold_for_files, size_of_files, COPIES_WHILE_SENT};
use sqlx::Row as _;
use std::collections::BTreeMap;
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
    /// Sees to it that the request has memory for the files `ids`, `copies` times, before it reads
    /// their bytes.
    pub(crate) async fn hold_files(&self, ids: &[Uuid], copies: usize) -> StoreResult<()> {
        let size = size_of_files(self.pool(), ids).await.map_err(failed)?;
        hold_for_files(size.saturating_mul(copies)).map_err(map_db_error)
    }

    pub(crate) async fn pg_get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        let Some(id) = id_of(file_id) else {
            return Ok(None);
        };
        self.hold_files(&[id], COPIES_WHILE_SENT).await?;
        self.read_file(id).await
    }

    /// The file `id` with its bytes, which the request has memory for already.
    async fn read_file(&self, id: Uuid) -> StoreResult<Option<StoredFile>> {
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

    pub(crate) async fn pg_images_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        names: &[&str],
    ) -> StoreResult<BTreeMap<String, StoredFile>> {
        let (table, columns) = match owner {
            ImageOwner::StatusPage => ("StatusPage", STATUS_PAGE_IMAGES.as_slice()),
            ImageOwner::Dashboard => ("Dashboard", DASHBOARD_IMAGES.as_slice()),
        };
        let asked: Vec<String> = columns
            .iter()
            .filter(|(_, name)| names.contains(name))
            .map(|(column, name)| format!(r#"('{name}', o."{column}")"#))
            .collect();
        let mut images = BTreeMap::new();
        let Some(owner_id) = id_of(owner_id) else {
            return Ok(images);
        };
        if asked.is_empty() {
            return Ok(images);
        }
        // Only a file of the owner's own project is shown (`FileOwnership`).
        let sql = format!(
            r#"SELECT image."as", f."_id" FROM "{table}" o
               CROSS JOIN LATERAL (VALUES {}) AS image ("as", "fileId")
               JOIN "File" f ON f."_id" = image."fileId" AND f."projectId" = o."projectId"
                   AND f."deletedAt" IS NULL
               WHERE o."_id" = $1 AND o."deletedAt" IS NULL"#,
            asked.join(", ")
        );
        let found: Vec<(String, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(owner_id)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        if found.is_empty() {
            return Ok(images);
        }
        let ids: Vec<Uuid> = found.iter().map(|(_, id)| *id).collect();
        self.hold_files(&ids, COPIES_WHILE_SENT).await?;
        for (name, id) in found {
            images.extend(self.read_file(id).await?.map(|image| (name, image)));
        }
        Ok(images)
    }
}
