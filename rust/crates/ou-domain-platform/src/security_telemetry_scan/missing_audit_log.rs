//! The audit log as a source of security events in the projects this server made without it.
//!
//! On the Enterprise Edition a new project watches its own audit log. This server's first releases
//! gave it the Community Edition's sources only, so nobody heard of an API key made there or a role
//! changed, and nothing said so. The first scan of a release that knows better gives these projects
//! the source, turned on and read from then on.
//!
//! That is done once for an installation, whatever its edition: a project made later has the
//! sources it is meant to have, and one with a row for the audit log, turned off or deleted too,
//! keeps what its people chose. Projects Node's server made are left alone, as Node leaves them.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::first_rust_migration_at;
use ou_security::telemetry_signals::SecurityTelemetrySourceKind;
use ou_workers::executors::data_migration_markers::{read_markers, record_marker};
use sqlx::PgPool;

/// Recorded once the projects have the source.
const MARKER: &str = "SecurityEvents:AuditLogSourceOfNewProjects";

/// Gives each project that lacks the source its audit log, unless that was done before.
///
/// # Errors
///
/// When the database cannot be read or written; nothing is recorded then.
pub(super) async fn give_source_once(
    pool: &PgPool,
    is_enterprise_edition: bool,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let done = read_markers(pool, &[MARKER.to_string()]).await;
    if !done.map_err(|e| e.to_string())?.is_empty() {
        return Ok(());
    }
    let since = first_rust_migration_at(pool).await;
    let Some(since) = since.map_err(|e| e.to_string())? else {
        return Ok(());
    };
    if is_enterprise_edition {
        // A project of a reseller without telemetry has no source at all, and gets none.
        let given = sqlx::query(
            r#"INSERT INTO "SecurityTelemetrySource"
                   ("version", "projectId", "kind", "isEnabled", "cursor", "createdByActorType")
               SELECT 1, p."_id", $2::text, true, $3, 'System'
               FROM "Project" p
               WHERE p."createdAt" >= $1 AND p."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "SecurityTelemetrySource" s
                             WHERE s."projectId" = p."_id")
                 AND NOT EXISTS (SELECT 1 FROM "SecurityTelemetrySource" s
                                 WHERE s."projectId" = p."_id" AND s."kind" = $2)"#,
        )
        .bind(since)
        .bind(SecurityTelemetrySourceKind::AuditLog.as_str())
        .bind(now.to_rfc3339_opts(SecondsFormat::Millis, true))
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
        tracing::info!(
            projects = given.rows_affected(),
            "SecurityTelemetryScanner: the projects made without the audit log among their sources of security events have it now"
        );
    }
    record_marker(pool, MARKER, now)
        .await
        .map_err(|e| e.to_string())
}
