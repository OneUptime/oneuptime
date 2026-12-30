//! How the server's own Slack and Microsoft Teams apps fare, as the code that
//! uses them tells it (#12944, Node's `WorkspaceAppOutcomes`):
//!
//! - the Slack request check (`ou_security::auth_middleware::SlackAuthorization`):
//!   whether each request Slack sends is accepted, or refused because its
//!   signature does not match `SLACK_APP_SIGNING_SECRET`, with the Slack
//!   workspaces a refused one names (#13058, [`named_slack_workspace_ids`]);
//! - the Slack token exchange (`ou-domain-platform`'s `oauth.v2.access`): how
//!   each exchange with the app's client ID and secret went, a project
//!   connecting Slack or a person signing in with it;
//! - the Teams bot's token requests (`MicrosoftTeamsClient::get_bot_access_token`):
//!   how each request to Microsoft Entra ID went, every project's posts';
//! - the Teams bot's posts (`WorkspaceBotPosts`): one that went out, or the
//!   bot itself refused by the Bot Framework (#13054);
//! - the tokens Teams sends the bot (`POST /api/microsoft-bot/messages`):
//!   accepted, or refused although the Bot Framework signed them, from the
//!   tenant the activity names (#13057).
//!
//! What writes it down ([`crate::workspace_app_recorder`]) is registered as
//! the server starts ([`register`]). Until then, and in a test that does not
//! register one, nothing is written: this module reaches no database, so the
//! code that tells it needs no stand-in. Telling never fails and never holds
//! a request up: what is told is handed to a task of its own, which nobody
//! waits for but a test.

use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::task::JoinHandle;

use crate::workspace_app_health::{
    MicrosoftTeamsIncomingOutcome, MicrosoftTeamsPostOutcome, MicrosoftTeamsSignInOutcome,
    SlackExchangeOutcome,
};

/// One thing the code that uses the apps tells (`WorkspaceAppOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceAppOutcome {
    /// A request from Slack, accepted or refused for its signature - a
    /// refused one with the Slack workspace and Enterprise organization ids
    /// its body names (#13058).
    SlackRequest {
        is_accepted: bool,
        workspace_ids: Vec<String>,
    },
    /// A token exchange with the Slack app's client ID and secret.
    SlackExchange(SlackExchangeOutcome),
    /// How the Teams bot's posts of a message went, as the Bot Framework answered.
    MicrosoftTeamsPost(MicrosoftTeamsPostOutcome),
    /// How the Teams bot's check of a token Teams sent went (#13057) - a
    /// refused one with the tenant its activity names.
    MicrosoftTeamsIncoming {
        outcome: MicrosoftTeamsIncomingOutcome,
        tenant_id: Option<String>,
    },
    /// A token request of the Teams bot: a token Entra gave, or why not.
    MicrosoftTeamsSignIn(MicrosoftTeamsSignInOutcome),
}

/// What writes the outcomes down (`WorkspaceAppOutcomeRecorder`). It never
/// fails: what it could not write is told again by the next request.
#[async_trait]
pub trait WorkspaceAppOutcomeRecorder: Send + Sync {
    async fn record(&self, outcome: WorkspaceAppOutcome);
}

/// The recorder outcomes are handed to, once the server registered one.
static RECORDER: RwLock<Option<Arc<dyn WorkspaceAppOutcomeRecorder>>> = RwLock::new(None);

/// Points the outcomes at `recorder`, or at nothing (`WorkspaceAppOutcomes.register`).
pub fn register(recorder: Option<Arc<dyn WorkspaceAppOutcomeRecorder>>) {
    *RECORDER.write().unwrap_or_else(PoisonError::into_inner) = recorder;
}

/// Whether a recorder is registered (`WorkspaceAppOutcomes.isRegistered`).
pub fn is_registered() -> bool {
    RECORDER
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

/// Hands an outcome to the recorder, on a task of its own: the task, which
/// only a test waits for, or none when no recorder is registered or there is
/// no runtime to run it on (`WorkspaceAppOutcomes.tell`).
pub fn tell(outcome: WorkspaceAppOutcome) -> Option<JoinHandle<()>> {
    let recorder = RECORDER
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    Some(ou_runtime::requests::spawn_on(&runtime, async move {
        recorder.record(outcome).await
    }))
}

/// A request from Slack, accepted or refused for its signature.
pub fn slack_request(is_accepted: bool, workspace_ids: Vec<String>) -> Option<JoinHandle<()>> {
    tell(WorkspaceAppOutcome::SlackRequest {
        is_accepted,
        workspace_ids,
    })
}

/// A token exchange with the Slack app's client ID and secret.
pub fn slack_exchange(outcome: SlackExchangeOutcome) -> Option<JoinHandle<()>> {
    tell(WorkspaceAppOutcome::SlackExchange(outcome))
}

/// How the Teams bot's posts of a message went.
pub fn microsoft_teams_post(outcome: MicrosoftTeamsPostOutcome) -> Option<JoinHandle<()>> {
    tell(WorkspaceAppOutcome::MicrosoftTeamsPost(outcome))
}

/// How the Teams bot's check of a token Teams sent went.
pub fn microsoft_teams_incoming(
    outcome: MicrosoftTeamsIncomingOutcome,
    tenant_id: Option<String>,
) -> Option<JoinHandle<()>> {
    tell(WorkspaceAppOutcome::MicrosoftTeamsIncoming { outcome, tenant_id })
}

/// A token request of the Teams bot.
pub fn microsoft_teams_sign_in(outcome: MicrosoftTeamsSignInOutcome) -> Option<JoinHandle<()>> {
    tell(WorkspaceAppOutcome::MicrosoftTeamsSignIn(outcome))
}

/// A request from Slack whose signature was checked, as the check tells it:
/// accepted, or refused with the workspaces its body names.
pub fn slack_request_checked(
    is_accepted: bool,
    content_type: Option<&str>,
    raw_body: &[u8],
) -> Option<JoinHandle<()>> {
    // Read only while something would write it down: a flood of forged
    // requests costs nothing then.
    if !is_registered() {
        return None;
    }
    let workspace_ids = if is_accepted {
        Vec::new()
    } else {
        named_slack_workspace_ids(content_type, raw_body)
    };
    slack_request(is_accepted, workspace_ids)
}

/// The Slack workspace and Enterprise organization ids a request's body
/// names (`SlackAuthorization.getNamedWorkspaceIds`): a slash command's
/// fields, an event's, or a press's `payload`, as Node's parsers read the
/// body - JSON, or a form. Read of a request refused for its signature, only
/// to be looked up among the workspaces this server is connected to
/// (#13058). A body that cannot be read names none.
pub fn named_slack_workspace_ids(content_type: Option<&str>, raw_body: &[u8]) -> Vec<String> {
    let media_type = content_type
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase());
    let body: Option<Map<String, Value>> = match media_type.as_deref() {
        Some("application/json") => serde_json::from_slice::<Value>(raw_body)
            .ok()
            .and_then(|body| body.as_object().cloned()),
        Some("application/x-www-form-urlencoded") => {
            let mut fields = Map::new();
            for (key, value) in url::form_urlencoded::parse(raw_body) {
                fields
                    .entry(key.into_owned())
                    .or_insert_with(|| Value::String(value.into_owned()));
            }
            Some(fields)
        }
        _ => None,
    };
    let Some(mut payload) = body else {
        return Vec::new();
    };
    if let Some(Value::String(inner)) = payload.get("payload") {
        match serde_json::from_str::<Value>(inner) {
            Ok(Value::Object(inner)) => payload = inner,
            _ => return Vec::new(),
        }
    }
    connection_ids(&slack_request_workspace(&payload))
}

/// Where a Slack request was made: its workspace and, in a Slack Enterprise
/// organization, the organization (`SlackRequestWorkspace`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackRequestWorkspace {
    /// The workspace it was made in (`T...`); empty when Slack did not say.
    pub team_id: String,
    /// The Enterprise organization the workspace is part of (`E...`), if any.
    pub enterprise_id: Option<String>,
    /// Made for OneUptime's installation in the whole organization.
    pub is_enterprise_install: bool,
}

/// A value as text, trimmed; empty for anything else (`textOf`).
fn text_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map_or("", str::trim)
}

/// The first of `values` that is text, not empty.
fn first_text<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> &'a str {
    values
        .into_iter()
        .map(text_of)
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

/// Where a request was made, by what its payload carries, as Slack's own
/// framework reads it (`SlackRequestWorkspaceUtil.read`): an event's
/// installation and workspace, a slash command's fields, or a press's, a
/// form's or a shortcut's team.
pub fn slack_request_workspace(payload: &Map<String, Value>) -> SlackRequestWorkspace {
    let object = |key: &str| payload.get(key).and_then(Value::as_object);
    let build = |team_id: &str, enterprise_id: &str, is_enterprise_install: Option<&Value>| {
        SlackRequestWorkspace {
            team_id: team_id.to_string(),
            enterprise_id: (!enterprise_id.is_empty()).then(|| enterprise_id.to_string()),
            // A command says it as text, everything else as a boolean.
            is_enterprise_install: matches!(is_enterprise_install, Some(Value::Bool(true)))
                || is_enterprise_install.and_then(Value::as_str) == Some("true"),
        }
    };
    let is_event = payload.get("type").and_then(Value::as_str) == Some("event_callback")
        || object("event").is_some();
    if is_event {
        let authorization = payload
            .get("authorizations")
            .and_then(Value::as_array)
            .and_then(|authorizations| authorizations.first())
            .and_then(Value::as_object);
        let event = object("event");
        let team_id = first_text([
            authorization.and_then(|it| it.get("team_id")),
            payload.get("team_id"),
            event.and_then(|it| it.get("team")),
        ]);
        let enterprise_id = first_text([
            authorization.and_then(|it| it.get("enterprise_id")),
            payload.get("enterprise_id"),
        ]);
        let is_enterprise_install = match authorization {
            Some(authorization) => authorization.get("is_enterprise_install"),
            None => payload.get("is_enterprise_install"),
        };
        return build(team_id, enterprise_id, is_enterprise_install);
    }
    if payload.get("command").is_some_and(Value::is_string) {
        return build(
            text_of(payload.get("team_id")),
            text_of(payload.get("enterprise_id")),
            payload.get("is_enterprise_install"),
        );
    }
    let team = object("team");
    let user = object("user");
    let view = object("view");
    let enterprise = object("enterprise");
    // A form's submission names, on the form, the workspace OneUptime is
    // installed in: a form opened from another workspace through a shared
    // channel has another team.
    let is_form_submission = matches!(
        payload.get("type").and_then(Value::as_str),
        Some("view_submission" | "view_closed")
    );
    let team_id = first_text([
        view.filter(|_| is_form_submission)
            .and_then(|it| it.get("app_installed_team_id")),
        team.and_then(|it| it.get("id")),
        payload.get("team_id"),
        user.and_then(|it| it.get("team_id")),
    ]);
    let enterprise_id = first_text([
        enterprise.and_then(|it| it.get("id")),
        team.and_then(|it| it.get("enterprise_id")),
        payload.get("enterprise_id"),
    ]);
    build(team_id, enterprise_id, payload.get("is_enterprise_install"))
}

/// The ids a request's projects are connected under, the installation it
/// says it is for first: the organization's for the organization's
/// installation, the workspace's otherwise. Empty when it names neither
/// (`SlackRequestWorkspaceUtil.getConnectionIds`).
pub fn connection_ids(workspace: &SlackRequestWorkspace) -> Vec<String> {
    let team_id = workspace.team_id.trim();
    let enterprise_id = workspace
        .enterprise_id
        .as_deref()
        .unwrap_or_default()
        .trim();
    let ids = if workspace.is_enterprise_install && !enterprise_id.is_empty() {
        [enterprise_id, team_id]
    } else {
        [team_id, enterprise_id]
    };
    let mut connection_ids: Vec<String> = Vec::new();
    for id in ids {
        if !id.is_empty() && !connection_ids.iter().any(|known| known == id) {
            connection_ids.push(id.to_string());
        }
    }
    connection_ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids_of(content_type: &str, body: &str) -> Vec<String> {
        named_slack_workspace_ids(Some(content_type), body.as_bytes())
    }

    #[test]
    fn a_slash_command_names_its_workspace_and_organization_as_text() {
        assert_eq!(
            ids_of(
                "application/x-www-form-urlencoded; charset=utf-8",
                "command=%2Foneuptime&team_id=T0123&enterprise_id=E0456&is_enterprise_install=true"
            ),
            vec!["E0456".to_string(), "T0123".to_string()]
        );
        assert_eq!(
            ids_of(
                "application/x-www-form-urlencoded",
                "command=%2Foneuptime&team_id=T0123&enterprise_id=E0456&is_enterprise_install=false"
            ),
            vec!["T0123".to_string(), "E0456".to_string()]
        );
    }

    #[test]
    fn an_event_names_its_installation_first() {
        let body = json!({
            "type": "event_callback",
            "team_id": "T0999",
            "authorizations": [{ "team_id": null, "enterprise_id": "E0456", "is_enterprise_install": true }],
            "event": { "team": "T0777" },
        });
        assert_eq!(
            ids_of("application/json", &body.to_string()),
            vec!["E0456".to_string(), "T0999".to_string()]
        );
        let plain = json!({ "event": { "team": "T0777" } });
        assert_eq!(
            ids_of("application/json", &plain.to_string()),
            vec!["T0777".to_string()]
        );
    }

    #[test]
    fn a_press_names_its_team_and_a_form_the_workspace_it_is_installed_in() {
        let press =
            json!({ "type": "block_actions", "team": { "id": "T0123", "enterprise_id": "E0456" } });
        let form = json!({
            "type": "view_submission",
            "team": { "id": "T0999" },
            "view": { "app_installed_team_id": "T0123" },
            "user": { "team_id": "T0888" },
        });
        let encode = |payload: &Value| {
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("payload", &payload.to_string())
                .finish()
        };
        assert_eq!(
            ids_of("application/x-www-form-urlencoded", &encode(&press)),
            vec!["T0123".to_string(), "E0456".to_string()]
        );
        assert_eq!(
            ids_of("application/x-www-form-urlencoded", &encode(&form)),
            vec!["T0123".to_string()]
        );
        // The organization's installation: the person's own team.
        let organization = json!({ "team": null, "user": { "team_id": "T0888" }, "enterprise": { "id": "E0456" }, "is_enterprise_install": true });
        assert_eq!(
            ids_of("application/x-www-form-urlencoded", &encode(&organization)),
            vec!["E0456".to_string(), "T0888".to_string()]
        );
    }

    #[test]
    fn a_body_that_cannot_be_read_names_nothing() {
        assert!(ids_of("application/json", "{not json").is_empty());
        assert!(ids_of("text/plain", "team_id=T0123").is_empty());
        assert!(ids_of("application/x-www-form-urlencoded", "payload=%7Bbroken").is_empty());
        assert!(named_slack_workspace_ids(None, b"{}").is_empty());
    }

    #[test]
    fn nothing_is_told_while_no_recorder_is_registered() {
        assert!(!is_registered());
        assert!(slack_request(true, Vec::new()).is_none());
        assert!(slack_request_checked(false, Some("application/json"), b"{}").is_none());
    }
}
