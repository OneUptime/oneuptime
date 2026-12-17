//! What OneUptime Health reads of the update check (#14399): what lies
//! between the release this server runs and the latest, as the update notice
//! reads it (Node's `readers.update`, `UpdateAvailableHealthUtil.fromUpdateStatus`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_admin::update_available::{InstallationHealthUpdate, ReleaseChanges, UpdateSource};
use ou_config::EnvSource;
use sqlx::PgPool;

use super::advisory::{build_update_status, UpdateState, UpdateStatus, UpdateStatusInput};
use super::job::{read_stored_update_check, UpdateCheckSettings};
use super::releases::ReleaseChannel;

/// The update check's record, read for OneUptime Health.
#[derive(Debug, Clone)]
pub struct HealthUpdates {
    pool: PgPool,
    settings: UpdateCheckSettings,
    is_self_hosted: bool,
}

impl HealthUpdates {
    /// Read from `pool`, with the settings `env` holds. `billing_enabled` on
    /// OneUptime Cloud, which is not told to upgrade itself.
    pub fn new(pool: PgPool, env: &EnvSource, billing_enabled: bool) -> Self {
        Self {
            pool,
            settings: UpdateCheckSettings::from_env(env),
            is_self_hosted: !billing_enabled,
        }
    }
}

#[async_trait]
impl UpdateSource for HealthUpdates {
    async fn update(&self) -> Result<Option<InstallationHealthUpdate>, String> {
        let stored = if self.is_self_hosted {
            read_stored_update_check(&self.pool)
                .await
                .map_err(|err| err.to_string())?
        } else {
            None
        };
        let status = build_update_status(&UpdateStatusInput {
            current_version: &self.settings.app_version,
            is_update_check_disabled: self.settings.is_disabled,
            is_self_hosted: self.is_self_hosted,
            channel: ReleaseChannel::followed(self.settings.channel, self.is_self_hosted),
            stored: stored.as_ref(),
        });
        Ok(health_update_of(&status))
    }
}

/// What the update status says lies in between (`fromUpdateStatus`): `None`
/// when there is no update to take.
pub fn health_update_of(status: &UpdateStatus) -> Option<InstallationHealthUpdate> {
    if !status.is_update_available {
        return None;
    }
    let newer_since = status
        .newer_release_since
        .as_deref()
        .filter(|since| !since.is_empty())
        .or(status.latest_version_published_at.as_deref())
        .and_then(|since| DateTime::parse_from_rfc3339(since).ok())
        .map(|since| since.with_timezone(&Utc));
    Some(InstallationHealthUpdate {
        breaking_changes: status
            .breaking_changes
            .iter()
            .map(|release| ReleaseChanges {
                version: release.version.clone(),
                changes: release.breaking_changes.clone(),
            })
            .collect(),
        breaking_change_count: status.breaking_change_count,
        are_breaking_changes_known: status.are_breaking_changes_known,
        is_security_update: matches!(
            status.state,
            UpdateState::SecurityUpdate | UpdateState::SecurityAdvisory
        ),
        newer_since,
    })
}
