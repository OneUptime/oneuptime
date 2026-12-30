//! The Slack and Microsoft Teams apps this server runs with (#14707, the
//! Node release's `workspaceAppFindings`): the check `workspace-apps`.
//!
//! Every project uses the server's one Slack app and its one Teams app, so
//! when either stops working - a Teams client secret that expired, a Slack
//! signing secret Slack's requests do not match, a setting left unset - it
//! stops for every project at once, and only the server's admins can put it
//! right. Where each app stands is read by a [`WorkspaceAppSource`] - the
//! Workers' reader of `GlobalConfig.slackAppHealth` and
//! `.microsoftTeamsAppHealth` with the settings the server runs with
//! (`ou_notifications::workspace_app_health`), by the same rules as the
//! server setup checklist's Slack and Microsoft Teams row - and OneUptime
//! Health says each problem of each app that fails in its own words, with
//! since when, its fix and the app's guide: worth a look, not something to
//! fix, as the apps are optional and OneUptime works without them.
//!
//! The Node release read these from the server setup checklist's Slack and
//! Microsoft Teams check, under its `server-setup` check. This release reads
//! them on their own, as a check of their own, and its `server-setup` check
//! (`crate::server_setup`) leaves that step to it, as Node's did: their
//! findings, ids and words are Node's.

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check: the Slack and Microsoft Teams apps.
pub const WORKSPACE_APPS_CHECK: &str = "workspace-apps";
/// Its finding, said with `-<app>-<problem>` after it
/// (`InstallationHealthFindingId.WorkspaceAppFailing`).
pub const WORKSPACE_APP_FAILING: &str = "workspace-app-failing";

/// A refusal OneUptime has no words for, kept with no reason, which Entra
/// never sends (`getValues`).
const NO_REASON_GIVEN: &str = "no reason given";
/// The Teams app's setting, said when its value is not to hand.
const TEAMS_APP_ID_SETTING: &str = "MICROSOFT_TEAMS_APP_CLIENT_ID";
/// The one problem whose words name Entra's sentence even without one.
const SIGN_IN_REFUSED: &str = "sign-in-refused";
/// The one problem whose words name the server's app ID.
const BOT_APP_ID_MISMATCH: &str = "bot-app-id-mismatch";

/// One thing wrong with an app that fails (`WorkspaceAppFailure`), as
/// OneUptime Health reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAppFailureFact {
    /// `slack` or `microsoft-teams`.
    pub app: String,
    /// What is wrong, as stored: `secret-expired`, `setting-missing`.
    pub problem: String,
    /// Since when: none for a setting that is not set.
    pub since: Option<DateTime<Utc>>,
    /// The provider's own code: `AADSTS7000222`, `bad_client_secret`.
    pub code: Option<String>,
    /// Entra's first sentence, for a refusal OneUptime has no words for.
    pub error: Option<String>,
    /// The settings that are not set, by their variables' names.
    pub setting: Option<String>,
    /// The app ID the server runs with, beside the one Teams' tokens are for.
    pub app_id: Option<String>,
}

/// Where the server's Slack and Microsoft Teams apps stand.
#[async_trait]
pub trait WorkspaceAppSource: Debug + Send + Sync {
    /// Each failure of each app that fails
    /// (`WorkspaceAppHealthStatus.readStatuses`): none while every app works,
    /// is not set up or is not checked yet.
    async fn failures(&self) -> Result<Vec<WorkspaceAppFailureFact>, String>;
}

/// What the apps say is wrong (`workspaceAppFindings`): each problem of each
/// app that fails, worth a look, in the problem's own words, with the
/// install's own fix where it has one, and the app's guide.
pub fn workspace_app_findings(
    failures: &[WorkspaceAppFailureFact],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    failures
        .iter()
        .filter_map(|failure| {
            let app = failure.app.trim();
            let problem = failure.problem.trim();
            let title = catalogue.word(&format!("workspaceAppTitle.{app}"));
            let words = catalogue.word(&format!("workspaceApp.{problem}"));
            if title.is_empty() || words.is_empty() {
                return None;
            }
            let fix = catalogue.install_words(&format!("workspaceAppFix.{problem}"), install_kind);
            let mut built = finding(
                WORKSPACE_APP_FAILING,
                InstallationHealthLevel::Warn,
                install_kind,
            )
            .title(title)
            .words(words)
            .fix(&fix)
            .value("app", title)
            .guide_path(catalogue.guide(&format!("workspaceApp.{app}")));
            if let Some(code) = &failure.code {
                built = built.value("code", code.as_str());
            }
            if failure.error.is_some() || failure.code.is_some() || problem == SIGN_IN_REFUSED {
                // A refusal kept with neither still reads whole.
                let error = failure
                    .error
                    .as_deref()
                    .or(failure.code.as_deref())
                    .unwrap_or(NO_REASON_GIVEN);
                built = built.value("error", error);
            }
            if let Some(setting) = &failure.setting {
                built = built.value("setting", setting.as_str());
            }
            if failure.app_id.is_some() || problem == BOT_APP_ID_MISMATCH {
                // Always the server's own: the setting's name when it is not to hand.
                built = built.value(
                    "appId",
                    failure.app_id.as_deref().unwrap_or(TEAMS_APP_ID_SETTING),
                );
            }
            if let Some(since) = failure.since {
                built = built.time("since", since);
            }
            let mut found = built.build();
            found.id = format!("{WORKSPACE_APP_FAILING}-{app}-{problem}");
            Some(found)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    fn failure(app: &str, problem: &str) -> WorkspaceAppFailureFact {
        WorkspaceAppFailureFact {
            app: app.to_string(),
            problem: problem.to_string(),
            since: None,
            code: None,
            error: None,
            setting: None,
            app_id: None,
        }
    }

    #[test]
    fn an_expired_teams_secret_is_worth_a_look_with_entras_code_since_when_and_its_guide() {
        let expired = WorkspaceAppFailureFact {
            since: at("2026-12-16T10:00:00Z"),
            code: Some("AADSTS7000222".to_string()),
            error: Some("AADSTS7000222: The provided client secret keys are expired.".to_string()),
            ..failure("microsoft-teams", "secret-expired")
        };
        let found = workspace_app_findings(&[expired], InstallKind::DockerCompose);
        assert_eq!(found.len(), 1);
        let finding = &found[0];
        assert_eq!(
            finding.id,
            "workspace-app-failing-microsoft-teams-secret-expired"
        );
        assert_eq!(finding.level, InstallationHealthLevel::Warn);
        assert_eq!(finding.title, "Microsoft Teams");
        assert!(finding
            .words
            .starts_with("The Microsoft Teams app's client secret has expired"));
        assert!(
            finding.sentence.contains("(AADSTS7000222)"),
            "{}",
            finding.sentence
        );
        assert_eq!(
            finding.values.get("app").map(String::as_str),
            Some("Microsoft Teams")
        );
        assert_eq!(
            finding
                .times
                .as_ref()
                .and_then(|times| times.get("since"))
                .map(String::as_str),
            Some("2026-12-16T10:00:00.000Z")
        );
        assert!(finding.fix_sentence.as_deref().is_some_and(|fix| fix
            .contains("MICROSOFT_TEAMS_APP_CLIENT_SECRET (Helm: microsoftTeamsApp.clientSecret)")));
        assert_eq!(
            finding.guide_path.as_deref(),
            Some("/docs/self-hosted/microsoft-teams-integration#when-oneuptime-health-says-the-microsoft-teams-app-does-not-work")
        );
        assert_eq!(finding.admin_path, None);
    }

    #[test]
    fn a_setting_left_unset_names_it_with_the_quickstarts_own_fix() {
        let missing = WorkspaceAppFailureFact {
            setting: Some("SLACK_APP_SIGNING_SECRET".to_string()),
            ..failure("slack", "setting-missing")
        };
        let found = workspace_app_findings(&[missing], InstallKind::DockerComposeQuickstart);
        let finding = &found[0];
        assert_eq!(finding.id, "workspace-app-failing-slack-setting-missing");
        assert_eq!(finding.title, "Slack");
        assert_eq!(
            finding.sentence,
            "The Slack app is only partly set up, so it does not fully work in any project. Not set: SLACK_APP_SIGNING_SECRET."
        );
        assert_eq!(
            finding.fix_sentence.as_deref(),
            Some("Set SLACK_APP_SIGNING_SECRET in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.")
        );
        assert_eq!(finding.times, None);
        assert_eq!(
            finding.guide_path.as_deref(),
            Some("/docs/self-hosted/slack-integration#when-oneuptime-health-says-the-slack-app-does-not-work")
        );
    }

    #[test]
    fn a_refusal_kept_with_no_reason_and_an_app_id_not_to_hand_still_read_whole() {
        let found = workspace_app_findings(
            &[
                failure("microsoft-teams", "sign-in-refused"),
                WorkspaceAppFailureFact {
                    code: Some("9a9a9a9a-0000-1111-2222-333333333333".to_string()),
                    ..failure("microsoft-teams", "bot-app-id-mismatch")
                },
            ],
            InstallKind::Kubernetes,
        );
        assert_eq!(
            found[0].values.get("error").map(String::as_str),
            Some("no reason given")
        );
        assert_eq!(
            found[1].values.get("appId").map(String::as_str),
            Some("MICROSOFT_TEAMS_APP_CLIENT_ID")
        );
        assert!(found[1]
            .sentence
            .contains("for the app ID 9a9a9a9a-0000-1111-2222-333333333333"));
        // An app or a problem the catalogue does not know says nothing.
        assert!(workspace_app_findings(
            &[
                failure("mattermost", "secret-expired"),
                failure("slack", "melted")
            ],
            InstallKind::Kubernetes
        )
        .is_empty());
    }
}
