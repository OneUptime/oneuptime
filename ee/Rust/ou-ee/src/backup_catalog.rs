//! The backups at the destination, read from their manifests, made the rows of the Backups page
//! (Node's `ee/Server/Backup/BackupCatalogSync.ts`):
//!
//! - A backup the table does not know (made by the installation this one replaces, or after the
//!   backup a restore went back to) becomes a row, found at the destination, ready to restore.
//! - A row the table does know is brought up to its manifest: a restore takes the table back to
//!   the moment of its backup, when that very backup was still running.
//! - A succeeded row at this destination whose backup is no longer there goes.
//!
//! Run after every restore, and from Find backups. The row of a finished backup that says it is
//! running is also put right on its own: as soon as a restore has switched to the backup's data,
//! and before what a stopped backup wrote is cleaned up.

use crate::backup_destination::{BackupDestination, BackupManifest};
use crate::backup_engine::{is_backup_name, said};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use uuid::Uuid;

/// What a sync found, and did (`BackupCatalogSyncResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CatalogSync {
    /// Backups at the destination.
    pub found: u32,
    /// The ones the table did not know.
    pub added: u32,
    /// The ones brought up to their manifest.
    pub updated: u32,
    /// Rows whose backup is gone.
    pub removed: u32,
    /// Folders with a manifest this release could not read.
    pub unreadable: Vec<String>,
}

/// The triggers a manifest may name; any other backup was found at the destination.
const MANIFEST_TRIGGERS: [&str; 4] = ["scheduled", "manual", "before-restore", "before-upgrade"];

struct KnownRun {
    id: Uuid,
    name: Option<String>,
    status: String,
    fingerprint: Option<String>,
    destination_type: Option<String>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for KnownRun {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            status: row.try_get("status")?,
            fingerprint: row.try_get("destinationFingerprint")?,
            destination_type: row.try_get("destinationType")?,
        })
    }
}

/// Brings the table of backups up to what is at `destination` (`BackupCatalogSync.sync`).
pub async fn sync_catalog(
    pool: &PgPool,
    destination: &BackupDestination,
) -> Result<CatalogSync, String> {
    let folder = destination.storage.folder_prefix();
    // Each backup is a folder: what is in it is not listed.
    let names: BTreeSet<String> = destination
        .storage
        .list_folders(folder)
        .await?
        .iter()
        .filter_map(|found| found.strip_prefix(folder)?.strip_suffix('/'))
        .filter(|name| is_backup_name(name))
        .map(str::to_string)
        .collect();
    let runs: Vec<KnownRun> = sqlx::query_as(
        r#"SELECT _id, name, status, "destinationFingerprint", "destinationType"
           FROM "BackupRun" WHERE kind = 'backup' AND "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await
    .map_err(said)?;
    let fingerprint = destination.fingerprint();
    let mut sync = CatalogSync::default();
    let mut seen = BTreeSet::new();
    for name in names {
        let manifest = match destination.read_manifest(&name).await {
            Ok(Some(manifest)) => manifest,
            // It is being written, or was deleted since it was listed.
            Ok(None) => continue,
            Err(err) => {
                tracing::warn!("Backups: could not read the manifest of {name}: {err}");
                sync.unreadable.push(name);
                continue;
            }
        };
        sync.found += 1;
        let manifest_id = Uuid::parse_str(&manifest.backup_id).ok();
        let known = runs
            .iter()
            .find(|run| run.name.as_deref() == Some(&name) || Some(run.id) == manifest_id);
        seen.insert(name);
        match known {
            Some(run)
                if run.status == "succeeded"
                    && run.fingerprint.as_deref() == Some(&fingerprint) => {}
            Some(run) => {
                write_finished_backup(pool, Some(run.id), &manifest, destination)
                    .await
                    .map_err(said)?;
                sync.updated += 1;
            }
            None => {
                write_finished_backup(pool, None, &manifest, destination)
                    .await
                    .map_err(said)?;
                sync.added += 1;
            }
        }
    }
    // Succeeded rows at this destination whose backup is gone from it.
    for run in runs {
        let is_here =
            destination.holds(run.fingerprint.as_deref(), run.destination_type.as_deref());
        let Some(name) = run.name.filter(|_| run.status == "succeeded" && is_here) else {
            continue;
        };
        if seen.contains(&name) || sync.unreadable.contains(&name) {
            continue;
        }
        sqlx::query(r#"DELETE FROM "BackupRun" WHERE _id = $1"#)
            .bind(run.id)
            .execute(pool)
            .await
            .map_err(said)?;
        sync.removed += 1;
    }
    Ok(sync)
}

/// The row of a backup at the destination, finished as its manifest says (`toRunFields`): the
/// row `run`, or the one with the backup's own id, which reads the same on every installation.
/// It is made, or brought up to the manifest; the steps of a row that did not know how its
/// backup ended go.
pub(crate) async fn write_finished_backup(
    pool: &PgPool,
    run: Option<Uuid>,
    manifest: &BackupManifest,
    destination: &BackupDestination,
) -> Result<(), sqlx::Error> {
    let id = run
        .or_else(|| Uuid::parse_str(&manifest.backup_id).ok())
        .unwrap_or_else(Uuid::new_v4);
    let trigger = if MANIFEST_TRIGGERS.contains(&manifest.trigger.as_str()) {
        &manifest.trigger
    } else {
        "found-at-destination"
    };
    let size = |bytes: u64| i64::try_from(bytes).unwrap_or(i64::MAX);
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "includesPostgres",
               "includesClickhouse", name, location, "destinationType", "destinationFingerprint",
               "startedAt", "finishedAt", "postgresSizeInBytes", "clickhouseSizeInBytes", manifest,
               "createdByActorType")
           VALUES ($1, 1, 'backup', $2, 'succeeded', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                   'System')
           ON CONFLICT (_id) DO UPDATE
           SET status = 'succeeded', "includesPostgres" = EXCLUDED."includesPostgres",
               "includesClickhouse" = EXCLUDED."includesClickhouse", name = EXCLUDED.name,
               location = EXCLUDED.location, "destinationType" = EXCLUDED."destinationType",
               "destinationFingerprint" = EXCLUDED."destinationFingerprint",
               "startedAt" = EXCLUDED."startedAt", "finishedAt" = EXCLUDED."finishedAt",
               "postgresSizeInBytes" = EXCLUDED."postgresSizeInBytes",
               "clickhouseSizeInBytes" = EXCLUDED."clickhouseSizeInBytes",
               manifest = EXCLUDED.manifest, error = NULL, "deletedAt" = NULL, "updatedAt" = NOW(),
               steps = CASE WHEN "BackupRun".status = 'succeeded' THEN "BackupRun".steps END,
               "runnerState" = NULL"#,
    )
    .bind(id)
    .bind(trigger)
    .bind(manifest.postgres.is_some())
    .bind(manifest.clickhouse.is_some())
    .bind(&manifest.name)
    .bind(destination.location_of(&manifest.name))
    .bind(&destination.destination_type)
    .bind(destination.fingerprint())
    .bind(manifest.started_at)
    .bind(manifest.finished_at)
    .bind(
        manifest
            .postgres
            .as_ref()
            .map(|part| size(part.size_in_bytes)),
    )
    .bind(
        manifest
            .clickhouse
            .as_ref()
            .map(|part| size(part.size_in_bytes)),
    )
    .bind(sqlx::types::Json(manifest))
    .execute(pool)
    .await
    .map(|_| ())
}
