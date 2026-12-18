//! What a restore of a backup would replace, and whether it can (Node's
//! `ee/Server/Backup/RestorePreview.ts`): read before anything is restored - by the restore
//! dialog, so it says what goes and what stays, and by the restore's first step, which refuses
//! on the same grounds.
//!
//! - `problems` refuse the restore: the backup is not at this destination, its files or its
//!   manifest are missing, a newer OneUptime made it, the tools or the database user cannot
//!   restore it;
//! - `warnings` allow it, with care: the backup's stored credentials were encrypted with
//!   another `ENCRYPTION_SECRET`, an older OneUptime made it (the restore upgrades it).
//!
//! Each has a code the dialog words in the reader's language, and an English sentence for the
//! API and the run's error.

use crate::backup_destination::{BackupDestination, BackupManifest, ManifestPostgres};
use crate::backup_postgres::PostgresServerInfo;
use crate::backup_runner::{sentence, BackupRunner};
use crate::postgres_tools::{find_postgres_tool_sets, pick_postgres_tool_set};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::cmp::Ordering;
use uuid::Uuid;

/// This OneUptime's version.
pub const ONEUPTIME_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The warnings a restore goes ahead with only once the master admin has said so, by code
/// (#12874): a backup made with another `ENCRYPTION_SECRET` restores credentials that read as
/// empty, password hashes no sign-in matches - and an installation that may not start again
/// until `ENCRYPTION_SECRET` is the backup's.
pub const WARNINGS_TO_ACKNOWLEDGE: [&str; 1] = ["encryption-secret-differs"];

/// Why a restore cannot go ahead, or what to take care of (`RestoreIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreIssue {
    /// `manifest-missing`, `older-version`...
    pub code: &'static str,
    /// The sentence.
    pub message: String,
}

fn issue(code: &'static str, message: impl Into<String>) -> RestoreIssue {
    RestoreIssue {
        code,
        message: message.into(),
    }
}

/// What stands in a restore's way when the user OneUptime connects as may not make the database
/// it restores into, beside the current one.
fn cannot_create_databases(info: &PostgresServerInfo) -> Option<RestoreIssue> {
    if info.is_superuser || info.can_create_databases {
        return None;
    }
    let user = &info.user;
    Some(issue(
        "cannot-create-databases",
        format!("The database user {user} may not create databases, which a restore needs: it restores into a new database beside the current one. Run ALTER USER {user} CREATEDB; and try again."),
    ))
}

/// The issues' sentences, one after another.
pub fn issues_text(issues: &[RestoreIssue]) -> String {
    issues
        .iter()
        .map(|issue| issue.message.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The warnings a request, or a run's state, acknowledges: those of its codes that need
/// acknowledging, each once (`readAcknowledgedWarnings`).
pub fn read_acknowledged_warnings(value: &Value) -> Vec<String> {
    let given = value.as_array().map(Vec::as_slice).unwrap_or_default();
    WARNINGS_TO_ACKNOWLEDGE
        .iter()
        .filter(|code| given.iter().any(|value| value.as_str() == Some(code)))
        .map(ToString::to_string)
        .collect()
}

/// The warnings that need acknowledging and were not (`getUnacknowledgedWarnings`).
pub fn unacknowledged_warnings(
    warnings: &[RestoreIssue],
    acknowledged: &[String],
) -> Vec<RestoreIssue> {
    warnings
        .iter()
        .filter(|warning| {
            WARNINGS_TO_ACKNOWLEDGE.contains(&warning.code)
                && !acknowledged.iter().any(|code| code == warning.code)
        })
        .cloned()
        .collect()
}

/// `14.0.88` against `14.0.90` (`compareOneUptimeVersions`): `None` when either is not a
/// release number (a development build says `unknown`).
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let parse = |value: &str| -> Option<Vec<u64>> {
        let core = value.trim().split('-').next().unwrap_or_default();
        let parts: Option<Vec<u64>> = core.split('.').map(|part| part.parse().ok()).collect();
        parts.filter(|parts| parts.len() >= 2)
    };
    let (mut left, mut right) = (parse(a)?, parse(b)?);
    let length = left.len().max(right.len());
    left.resize(length, 0);
    right.resize(length, 0);
    Some(left.cmp(&right))
}

/// A backup, as its `BackupRun` row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRow {
    /// The run that made it.
    pub id: Uuid,
    /// Its name; a run that never started has none.
    pub name: Option<String>,
    /// `succeeded`, for one that can be restored.
    pub status: String,
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
    /// The destination it was made at.
    pub destination_fingerprint: Option<String>,
    /// That destination's storage.
    pub destination_type: Option<String>,
    /// Whether it holds ClickHouse.
    pub includes_clickhouse: bool,
}

/// What a restore of a backup would replace (`RestorePreview`).
#[derive(Debug, Clone, PartialEq)]
pub struct RestorePreview {
    /// The backup: its id, name, start and what it holds.
    pub backup: Value,
    /// What is here now.
    pub current: Value,
    /// Why it cannot be restored.
    pub problems: Vec<RestoreIssue>,
    /// What to take care of.
    pub warnings: Vec<RestoreIssue>,
    /// What the backup holds, for the restore itself.
    pub manifest: Option<BackupManifest>,
}

impl RestorePreview {
    /// The preview as the API answers it: the manifest is the server's own
    /// (`restorePreviewToJson`).
    pub fn to_json(&self) -> Value {
        json!({
            "backup": self.backup,
            "current": self.current,
            "problems": self.problems,
            "warnings": self.warnings,
        })
    }
}

impl BackupRunner<'_> {
    /// Reads what a restore of `backup` would replace, and whether it can
    /// (`buildRestorePreview`).
    pub async fn restore_preview(
        &self,
        backup: &BackupRow,
        destination: &BackupDestination,
        includes_postgres: bool,
        includes_clickhouse: bool,
    ) -> RestorePreview {
        let name = backup.name.as_deref().unwrap_or_default();
        let started = backup
            .started_at
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
            .unwrap_or_default();
        let mut preview = RestorePreview {
            backup: json!({
                "id": backup.id, "name": name, "startedAt": started,
                "oneuptimeVersion": "", "postgres": null, "clickhouse": null,
            }),
            current: json!({
                "oneuptimeVersion": ONEUPTIME_VERSION, "postgres": null, "clickhouse": null,
            }),
            problems: Vec::new(),
            warnings: Vec::new(),
            manifest: None,
        };
        if backup.status != "succeeded" {
            preview.problems.push(issue(
                "not-succeeded",
                "Only a backup that succeeded can be restored.",
            ));
            return preview;
        }
        if !destination.holds(
            backup.destination_fingerprint.as_deref(),
            backup.destination_type.as_deref(),
        ) {
            preview.problems.push(issue(
                "previous-destination",
                "This backup is at a previous destination. Set that destination again in Settings > Backups to restore it.",
            ));
            return preview;
        }
        let manifest = match destination.read_manifest(name).await {
            Ok(Some(manifest)) => manifest,
            Ok(None) => {
                let at = destination
                    .storage
                    .display_location(&destination.manifest_key(name));
                preview.problems.push(issue(
                    "manifest-missing",
                    format!(
                        "The backup's manifest is not at {at}: the backup was deleted or moved."
                    ),
                ));
                return preview;
            }
            Err(err) => {
                preview.problems.push(issue(
                    "manifest-unreadable",
                    format!("The backup's manifest could not be read: {}", sentence(err)),
                ));
                return preview;
            }
        };
        preview.backup["oneuptimeVersion"] = json!(manifest.oneuptime_version);
        if let Some(postgres) = &manifest.postgres {
            preview.backup["postgres"] = json!({
                "sizeInBytes": postgres.size_in_bytes,
                "serverVersion": postgres.server_version,
                "counts": postgres.counts,
            });
        }
        if let Some(clickhouse) = &manifest.clickhouse {
            preview.backup["clickhouse"] = json!({
                "sizeInBytes": clickhouse.size_in_bytes,
                "serverVersion": clickhouse.server_version,
            });
        }
        let made_by = &manifest.oneuptime_version;
        match compare_versions(made_by, ONEUPTIME_VERSION) {
            Some(Ordering::Greater) => preview.problems.push(issue(
                "newer-version",
                format!("OneUptime {made_by} made this backup, which is newer than this installation ({ONEUPTIME_VERSION}). Update OneUptime first, then restore."),
            )),
            Some(Ordering::Less) => preview.warnings.push(issue(
                "older-version",
                format!("OneUptime {made_by} made this backup. The restore brings its data up to {ONEUPTIME_VERSION}."),
            )),
            _ => {}
        }
        if includes_postgres {
            self.preview_postgres(&manifest, name, destination, &mut preview)
                .await;
        }
        if includes_clickhouse {
            self.preview_clickhouse(&manifest, name, destination, &mut preview)
                .await;
        }
        preview.manifest = Some(manifest);
        preview
    }

    async fn preview_postgres(
        &self,
        manifest: &BackupManifest,
        name: &str,
        destination: &BackupDestination,
        preview: &mut RestorePreview,
    ) {
        let Some(postgres) = &manifest.postgres else {
            preview.problems.push(issue(
                "postgres-missing",
                "This backup holds no PostgreSQL.",
            ));
            return;
        };
        let stored = destination
            .storage
            .object_size(&destination.postgres_key(name))
            .await;
        let missing = match stored {
            Ok(Some(size)) if size == postgres.size_in_bytes => None,
            Ok(Some(size)) => Some(format!(
                "The PostgreSQL dump at the destination is {size} bytes, not the {} the manifest names.",
                postgres.size_in_bytes
            )),
            Ok(None) => {
                Some("The PostgreSQL dump is not at the destination any more.".to_string())
            }
            Err(err) => Some(format!(
                "The PostgreSQL dump could not be looked up: {}",
                sentence(err)
            )),
        };
        if let Some(message) = missing {
            preview
                .problems
                .push(issue("postgres-file-missing", message));
        }
        if let Err(err) = self.preview_current_postgres(postgres, preview).await {
            preview.problems.push(issue("tools-missing", sentence(err)));
        }
        let (secret, previous) = self.store.encryption_secrets();
        match manifest.reads_encryption(&secret, previous.as_deref()) {
            Some(true) => {}
            Some(false) => preview.warnings.push(issue(
                "encryption-secret-differs",
                "This backup was made with another ENCRYPTION_SECRET. The credentials stored in it (SMTP, API keys, integrations) cannot be read after the restore, password sign-ins fail and OneUptime may not start again, unless you set ENCRYPTION_SECRET to the old value and restart OneUptime first.",
            )),
            None => preview.warnings.push(issue(
                "encryption-unknown",
                "The backup does not say which ENCRYPTION_SECRET it was made with. If it differs from this installation's, stored credentials cannot be read after the restore.",
            )),
        }
    }

    /// The PostgreSQL here now, and whether this installation can restore one: its user may
    /// create databases, and its tools are new enough.
    async fn preview_current_postgres(
        &self,
        postgres: &ManifestPostgres,
        preview: &mut RestorePreview,
    ) -> Result<(), String> {
        let said = |err: sqlx::Error| err.to_string();
        let info = self.postgres.server_info().await.map_err(said)?;
        let contents = self
            .postgres
            .contents(self.postgres.live())
            .await
            .map_err(said)?;
        preview.current["postgres"] = json!({
            "database": info.database,
            "sizeInBytes": info.size_in_bytes,
            "counts": contents.counts,
        });
        preview.problems.extend(cannot_create_databases(&info));
        let sets = find_postgres_tool_sets(self.env).await;
        pick_postgres_tool_set(&sets, info.major, major_of(&postgres.tool_version)).map(|_| ())
    }

    async fn preview_clickhouse(
        &self,
        manifest: &BackupManifest,
        name: &str,
        destination: &BackupDestination,
        preview: &mut RestorePreview,
    ) {
        if manifest.clickhouse.is_none() {
            preview.problems.push(issue(
                "clickhouse-missing",
                "This backup holds no ClickHouse.",
            ));
            return;
        }
        let metadata = destination
            .storage
            .object_size(&destination.clickhouse_metadata_key(name))
            .await;
        if !matches!(metadata, Ok(Some(_))) {
            preview.problems.push(issue(
                "clickhouse-file-missing",
                "ClickHouse's part of the backup is not at the destination any more.",
            ));
        }
        // Unread, the dialog names no size for the current telemetry.
        if let Ok(size) = self.clickhouse.size_in_bytes().await {
            preview.current["clickhouse"] =
                json!({ "database": self.clickhouse.database(), "sizeInBytes": size });
        }
    }
}

/// The major version of a tool's version (`18.1` -> 18), 0 for none.
pub fn major_of(version: &str) -> u32 {
    version
        .split(|character: char| !character.is_ascii_digit())
        .next()
        .and_then(|major| major.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_who_may_not_create_databases_is_told_how_to_let_it() {
        let mut info = PostgresServerInfo {
            major: 18,
            version: "18.1".to_string(),
            database: "oneuptimedb".to_string(),
            size_in_bytes: 0,
            user: "oneuptime".to_string(),
            is_superuser: false,
            can_create_databases: false,
            encoding: "UTF8".to_string(),
        };
        let problem = cannot_create_databases(&info).map(|problem| (problem.code, problem.message));
        assert_eq!(
            problem,
            Some((
                "cannot-create-databases",
                "The database user oneuptime may not create databases, which a restore needs: it restores into a new database beside the current one. Run ALTER USER oneuptime CREATEDB; and try again.".to_string()
            ))
        );
        info.can_create_databases = true;
        assert_eq!(cannot_create_databases(&info), None);
    }
}
