//! How the server's Microsoft Teams app signs in to Microsoft Entra ID: as the bot, which writes,
//! and as the app, which reads and changes an organization through Microsoft Graph.

use std::fmt;
use std::time::{Duration, Instant};

use chrono::Utc;
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use thiserror::Error;

use super::client::{encode_uri_segment, text_field, MicrosoftTeamsClient};
use super::TeamsError;
use crate::no_answer::not_reached;
use crate::tries::{Failure, WayOut};
use crate::workspace_app_health::{
    entra_not_answered, read_entra_token_answer, EntraErrorReading, MicrosoftTeamsSignInOutcome,
};
use crate::workspace_app_outcomes::microsoft_teams_sign_in;
use crate::workspace_refusal::{describe_teams_error, project_not_connected_line};
use crate::workspace_user_groups::iso_time;
use crate::workspace_user_groups::teams::{TeamsAppCredentials, TeamsConnection};

/// How long before a token runs out a new one is asked for.
const RENEWED_BEFORE: Duration = Duration::from_secs(300);

/// How long a token is good for when Entra ID does not say, and the longest one is kept.
const SECONDS_UNSAID: u64 = 3_600;
const MOST_SECONDS: u64 = 86_400;

/// A token Microsoft Entra ID gave.
struct NewToken {
    token: String,
    lasts: Duration,
}

/// Why Microsoft Entra ID gave none: for who asked, and as OneUptime Health reads it.
struct NotSignedIn {
    error: TeamsError,
    reading: Box<EntraErrorReading>,
}

/// The token an app's bot writes with, kept while it is good.
pub(super) struct BotToken {
    app: TeamsAppCredentials,
    token: String,
    good_until: Instant,
}

/// The token is not printed.
impl fmt::Debug for BotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BotToken")
            .field("app", &self.app)
            .field("good_until", &self.good_until)
            .finish_non_exhaustive()
    }
}

/// Why a project has no Microsoft Graph token, in words for its members.
#[derive(Debug, Error)]
pub enum NoGraphToken {
    /// The project's connection names no organization.
    #[error("{}", project_not_connected_line("Microsoft Teams"))]
    NotConnected,
    /// Microsoft did not sign the server's app in to the project's organization.
    #[error("{}", describe_teams_error(.0))]
    NotSignedIn(TeamsError),
}

impl MicrosoftTeamsClient {
    /// The token `app`'s bot writes with, whichever organization it writes to: asked of Entra ID
    /// again five minutes before it runs out.
    ///
    /// The bot signs in where its app is registered, not at the tenant of who reads the message:
    /// Microsoft gives a single-tenant bot its token there alone
    /// (<https://learn.microsoft.com/azure/bot-service/rest-api/bot-framework-rest-connector-authentication>).
    pub async fn get_bot_access_token(
        &self,
        app: &TeamsAppCredentials,
    ) -> Result<String, TeamsError> {
        self.check_cloud()?;
        let client = app.client().ok_or(TeamsError::NoApp)?;
        // Whoever asks while one is on its way waits for it: no second one is asked for.
        let mut kept = self.bot_token.lock().await;
        if let Some(kept) = kept.as_ref() {
            if kept.app == *app && kept.good_until > Instant::now() + RENEWED_BEFORE {
                return Ok(kept.token.clone());
            }
        }
        let scope = self.cloud.hosts().bot_oauth_scope;
        let signed_in = self.sign_in(app.bot_tenant(), client, scope).await;
        // For OneUptime Health, which says how the server's app fares (#12944).
        let _ = microsoft_teams_sign_in(match &signed_in {
            Ok(_) => MicrosoftTeamsSignInOutcome::SignedIn,
            Err(refused) => MicrosoftTeamsSignInOutcome::NotSignedIn((*refused.reading).clone()),
        });
        let NewToken { token, lasts } = signed_in.map_err(|refused| refused.error)?;
        *kept = Some(BotToken {
            app: app.clone(),
            token: token.clone(),
            good_until: Instant::now() + lasts,
        });
        Ok(token)
    }

    /// The token `app` reads and changes a project's organization with, through Microsoft Graph
    /// (`MicrosoftTeamsUtil.getValidAccessToken`): the one the project's `connection` keeps, else
    /// a new one, five minutes before that runs out. It is kept there so that every server has the
    /// one an admin's consent renewed, which allows what they consented to.
    pub async fn graph_token(
        &self,
        app: &TeamsAppCredentials,
        service: &PgService,
        connection: &TeamsConnection,
    ) -> Result<String, NoGraphToken> {
        self.graph_token_for_connection(app, Some(service), connection)
            .await
    }

    /// Like [`Self::graph_token`], persisting a refreshed token when `service` is provided.
    pub async fn graph_token_for_connection(
        &self,
        app: &TeamsAppCredentials,
        service: Option<&PgService>,
        connection: &TeamsConnection,
    ) -> Result<String, NoGraphToken> {
        self.check_cloud().map_err(NoGraphToken::NotSignedIn)?;
        let tenant_id = connection.tenant_id.trim();
        if tenant_id.is_empty() {
            return Err(NoGraphToken::NotConnected);
        }
        let kept = Some(&connection.auth_token).filter(|token| token.contains('.'));
        let left = connection
            .auth_token_expires_at
            .map(|at| (at - Utc::now()).to_std().unwrap_or_default());
        if let Some(token) = kept.filter(|_| left > Some(RENEWED_BEFORE)) {
            return Ok(token.clone());
        }
        let signed_in = match app.client() {
            Some(client) => {
                let scope = format!("{}/.default", self.cloud.hosts().graph_origin);
                let signed_in = self.sign_in(tenant_id, client, &scope).await;
                signed_in.map_err(|refused| refused.error)
            }
            None => Err(TeamsError::NoApp),
        };
        match signed_in {
            Ok(new) => {
                if let Some(service) = service {
                    keep(service, connection, &new).await;
                }
                Ok(new.token)
            }
            Err(error) => {
                tracing::error!(project_id = %connection.project_id, %error, "The Microsoft Teams app could not sign in to a project's organization.");
                // The kept one still works, unless it is known to have run out.
                kept.filter(|_| left != Some(Duration::ZERO))
                    .cloned()
                    .ok_or(NoGraphToken::NotSignedIn(error))
            }
        }
    }

    /// Asks Microsoft Entra ID for a token for `scope` at `tenant_id`, for the app with this
    /// client ID and secret.
    async fn sign_in(
        &self,
        tenant_id: &str,
        (client_id, client_secret): (&str, &str),
        scope: &str,
    ) -> Result<NewToken, NotSignedIn> {
        // The tenant is one path segment, escaped as Node's `encodeURIComponent` escapes it, so
        // no tenant value can point the request elsewhere.
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.sign_in_origin(),
            encode_uri_segment(tenant_id)
        );
        let form = [
            ("grant_type", "client_credentials"),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("scope", scope),
        ];
        let sent = self
            .tries(WayOut::ChatRequest)
            .response(|| self.client.post(&url).form(&form));
        let response = sent.await.map_err(|error| {
            let why = not_reached("Microsoft Entra ID", error);
            NotSignedIn {
                reading: Box::new(entra_not_answered(&why)),
                error: TeamsError::SignInNotReached(why),
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            // A refusal is its status and Entra ID's reason, when the body carries one (a proxy's
            // HTML error page does not).
            let text = response.text().await.unwrap_or_default();
            let body: Value = serde_json::from_str(&text).unwrap_or_default();
            let reason = body
                .get("error_description")
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("token request rejected");
            let why = format!("HTTP {}: {reason}", status.as_u16());
            let reading =
                read_entra_token_answer(status.as_u16(), status.canonical_reason(), &text);
            return Err(NotSignedIn {
                error: if Failure::of_status(status.as_u16()).is_some() {
                    TeamsError::SignInNotAnswered(why)
                } else {
                    TeamsError::TokenExchange(why)
                },
                reading: Box::new(reading),
            });
        }
        let without_token = |why: String| {
            let says = "Microsoft Entra ID answered without a token.";
            NotSignedIn {
                error: TeamsError::SignInNotAnswered(why),
                reading: Box::new(entra_not_answered(says)),
            }
        };
        let body: Value = response
            .json()
            .await
            .map_err(|error| without_token(format!("invalid token JSON: {error}")))?;
        let token = text_field(&body, "access_token")
            .ok_or_else(|| without_token("missing access_token".to_owned()))?;
        let seconds = body.get("expires_in").and_then(Value::as_u64);
        Ok(NewToken {
            token,
            lasts: Duration::from_secs(seconds.unwrap_or(SECONDS_UNSAID).min(MOST_SECONDS)),
        })
    }
}

/// Keeps a project's `new` token on its connection. Only the token's own columns are written:
/// every member may read `miscData`.
async fn keep(service: &PgService, connection: &TeamsConnection, new: &NewToken) {
    let Some(table) = find_table("WorkspaceProjectAuthToken") else {
        return;
    };
    let connected = Map::from_iter([
        ("projectId".to_owned(), json!(connection.project_id)),
        ("workspaceType".to_owned(), json!("MicrosoftTeams")),
        (
            "workspaceProjectId".to_owned(),
            json!(connection.tenant_id.trim()),
        ),
    ]);
    let runs_out = iso_time(Utc::now() + new.lasts);
    let token = Map::from_iter([
        ("authToken".to_owned(), json!(new.token)),
        ("authTokenExpiresAt".to_owned(), json!(runs_out)),
    ]);
    let server = InteractionProps::root();
    let kept = service.update_one_by(table, connected, token, &server);
    if let Err(error) = kept.await {
        tracing::error!(%error, "Could not keep the refreshed Microsoft Teams access token.");
    }
}
