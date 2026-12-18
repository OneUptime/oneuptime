//! The server's own Slack and Microsoft Teams apps, as OneUptime Health reads
//! them (#14707): where each stands, from the settings the server runs with
//! and the entries `GlobalConfig.slackAppHealth` and
//! `.microsoftTeamsAppHealth` keep (`ou_notifications::workspace_app_health`),
//! by the rules the server setup checklist's Slack and Microsoft Teams row
//! reads them with.

use chrono::{DateTime, Utc};
use ou_admin::workspace_apps::{WorkspaceAppFailureFact, WorkspaceAppSource};
use ou_notifications::workspace_app_health::{
    read_workspace_app_health, workspace_app_statuses, MicrosoftTeamsAppSettings, SlackAppSettings,
    WorkspaceAppState, WorkspaceAppStatus,
};
use sqlx::PgPool;

/// The server's Slack and Microsoft Teams apps, as OneUptime Health reads them.
#[derive(Debug, Clone)]
pub struct HealthWorkspaceApps {
    pool: PgPool,
    slack: SlackAppSettings,
    microsoft_teams: MicrosoftTeamsAppSettings,
}

impl HealthWorkspaceApps {
    /// The apps with the settings `lookup` reads, their entries read from
    /// the `GlobalConfig` of `pool`.
    pub fn new(pool: PgPool, lookup: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            pool,
            slack: SlackAppSettings::from_lookup(&lookup),
            microsoft_teams: MicrosoftTeamsAppSettings::from_lookup(&lookup),
        }
    }
}

fn time_of(text: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text?.trim())
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// Each failure of each app that fails, as OneUptime Health reads them.
pub fn failure_facts(statuses: &[WorkspaceAppStatus]) -> Vec<WorkspaceAppFailureFact> {
    statuses
        .iter()
        .filter(|status| status.state == WorkspaceAppState::Failing)
        .flat_map(|status| {
            status
                .failures
                .iter()
                .map(|failure| WorkspaceAppFailureFact {
                    app: status.app.as_str().to_string(),
                    problem: failure.problem.as_str().to_string(),
                    since: time_of(failure.since.as_deref()),
                    code: failure.code.clone(),
                    error: failure.error.clone(),
                    setting: failure.setting.clone(),
                    app_id: failure.app_id.clone(),
                })
        })
        .collect()
}

#[async_trait::async_trait]
impl WorkspaceAppSource for HealthWorkspaceApps {
    async fn failures(&self) -> Result<Vec<WorkspaceAppFailureFact>, String> {
        let (slack, microsoft_teams) = read_workspace_app_health(&self.pool)
            .await
            .map_err(|err| err.to_string())?;
        Ok(failure_facts(&workspace_app_statuses(
            &self.slack,
            &self.microsoft_teams,
            slack.as_ref(),
            microsoft_teams.as_ref(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_notifications::workspace_app_health::{
        WorkspaceApp, WorkspaceAppFailure, WorkspaceAppProblem,
    };

    fn status(
        app: WorkspaceApp,
        state: WorkspaceAppState,
        failures: Vec<WorkspaceAppFailure>,
    ) -> WorkspaceAppStatus {
        WorkspaceAppStatus {
            app,
            state,
            failures,
            last_worked_at: None,
            last_checked_at: None,
            check_problem: None,
        }
    }

    #[test]
    fn each_failure_of_each_app_that_fails_is_read_as_oneuptime_health_reads_it() {
        let expired = WorkspaceAppFailure {
            problem: WorkspaceAppProblem::SecretExpired,
            since: Some("2026-12-16T10:00:00.000Z".to_string()),
            code: Some("AADSTS7000222".to_string()),
            error: None,
            setting: None,
            app_id: None,
        };
        let refused = WorkspaceAppFailure {
            problem: WorkspaceAppProblem::BotAppIdMismatch,
            since: Some("2026-12-16T11:00:00.000Z".to_string()),
            code: Some("other-app".to_string()),
            error: None,
            setting: None,
            app_id: Some("app-id".to_string()),
        };
        let facts = failure_facts(&[
            status(WorkspaceApp::Slack, WorkspaceAppState::Working, Vec::new()),
            status(
                WorkspaceApp::MicrosoftTeams,
                WorkspaceAppState::Failing,
                vec![expired, refused],
            ),
        ]);
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0].app, "microsoft-teams");
        assert_eq!(facts[0].problem, "secret-expired");
        assert_eq!(
            facts[0].since.map(|since| since.to_rfc3339()),
            Some("2026-12-16T10:00:00+00:00".to_string())
        );
        assert_eq!(facts[0].code.as_deref(), Some("AADSTS7000222"));
        assert_eq!(facts[1].problem, "bot-app-id-mismatch");
        assert_eq!(facts[1].app_id.as_deref(), Some("app-id"));
        // Not set up, or not checked yet: nothing to say.
        assert!(failure_facts(&[status(
            WorkspaceApp::Slack,
            WorkspaceAppState::Untested,
            Vec::new()
        )])
        .is_empty());
    }
}
