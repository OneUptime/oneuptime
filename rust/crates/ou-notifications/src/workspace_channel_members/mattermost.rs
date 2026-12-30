//! Who is in a Mattermost channel, who somebody is on the server, and adding somebody to one, by
//! the project's bot (Node's `MattermostUtil` calls the channel card makes).
//!
//! Mattermost's own rules differ from Slack's (its server's `api4/channel.go`, `app/channel.go`):
//!
//! - It lists a channel's people only for somebody in it, a public channel's too. Looking at a page
//!   joins nothing, so a public channel the bot left is out of sight until the bot is back.
//! - It takes people into an archived channel without a word, so OneUptime reads first whether it
//!   is archived, and adds nobody.
//! - It answers somebody in the channel already as somebody it added, so OneUptime reads first who
//!   is in it.
//! - It lets the bot add a guest. Somebody outside the channel's team is refused, with a 404 only
//!   the error's id tells from a channel that is gone.

use ou_db_pg::workspace_messaging::WorkspaceType;
use reqwest::Method;
use serde_json::{json, Value};
use std::fmt;

use super::{ChannelMembers, ChannelState};
use crate::workspace_bot_posts::ServerError;
use crate::workspace_channel_links::is_mattermost_id;
use crate::workspace_connection::ProjectAuth;

/// How many accounts are read a page.
const MEMBERS_PER_PAGE: usize = 200;

/// How the error's id ends when an account is added to a channel of a team it is not in, and the
/// id for an account removed from the team.
const NOT_IN_TEAM_ERROR_ID_END: &str = "team.get_member.missing.app_error";
const REMOVED_FROM_TEAM_ERROR_ID: &str = "api.channel.add_user.to.channel.failed.deleted.app_error";

/// How the error's id ends when the account to add does not exist, and the id for an account
/// deactivated.
const NO_ACCOUNT_ERROR_ID_END: &str = "user.missing_account.const";
const DEACTIVATED_ACCOUNT_ERROR_ID: &str = "app.channel.add_member.deleted_user.app_error";

/// What a project's Mattermost connection holds that the card needs: its server, its bot's token
/// and id, and the teams a channel's address names.
#[derive(Clone)]
pub(super) struct MattermostConnection {
    pub(super) server_url: String,
    token: String,
    pub(super) bot_user_id: String,
    pub(super) auth: ProjectAuth,
}

impl fmt::Debug for MattermostConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MattermostConnection")
            .field("server_url", &self.server_url)
            .field("token", &"[REDACTED]")
            .field("bot_user_id", &self.bot_user_id)
            .field("auth", &self.auth)
            .finish()
    }
}

impl MattermostConnection {
    /// The connection a project's stored one is; none for one OneUptime cannot read
    /// (`MattermostConnection.fromAuthToken`).
    pub(super) fn of(auth: ProjectAuth) -> Option<Self> {
        let (server_url, token, _) = auth.mattermost_credentials()?;
        let bot_user_id = auth
            .connection_value("botUserId")
            .filter(|id| is_mattermost_id(id))?;
        Some(Self {
            server_url,
            token,
            bot_user_id,
            auth,
        })
    }
}

/// A Mattermost account, as OneUptime reads one (`readUser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MattermostAccount {
    pub(super) id: String,
    pub(super) username: String,
    /// First and last name, or the nickname, when the account has one.
    pub(super) display_name: String,
    pub(super) is_bot: bool,
    /// Its email address, when the server shows people's to the bot.
    pub(super) email: String,
    pub(super) is_deactivated: bool,
}

/// An account Mattermost answered with; none for one OneUptime cannot read.
fn account_of(user: &Value) -> Option<MattermostAccount> {
    let id = user["id"].as_str().filter(|id| is_mattermost_id(id))?;
    let text = |key: &str| user[key].as_str().unwrap_or_default();
    let full_name = format!("{} {}", text("first_name"), text("last_name"));
    let display_name = match full_name.trim() {
        "" => text("nickname").trim().to_string(),
        name => name.to_string(),
    };
    Some(MattermostAccount {
        id: id.to_string(),
        username: text("username").to_string(),
        display_name,
        is_bot: user["is_bot"].as_bool() == Some(true),
        email: text("email").trim().to_string(),
        is_deactivated: user["delete_at"].as_f64().is_some_and(|at| at > 0.0),
    })
}

/// A channel, as Mattermost describes one (`readChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MattermostChannel {
    pub(super) name: String,
    /// The team it is in.
    pub(super) team_id: Option<String>,
    /// `O` for a public channel, `P` for a private one.
    pub(super) kind: String,
    /// Archived: Mattermost keeps the channel and everybody in it.
    pub(super) is_archived: bool,
}

/// What a Mattermost answer is when OneUptime cannot read it: as a server that did not answer.
fn unreadable(what: &str) -> ServerError {
    ServerError {
        status: None,
        code: String::new(),
        message: format!("Mattermost answered with {what} OneUptime could not read."),
    }
}

/// A token Mattermost no longer takes: revoked, or its bot deactivated.
pub(super) fn is_unauthorized(error: &ServerError) -> bool {
    error.status == Some(401)
}

/// Mattermost could not answer now: down, its rate limit, or no answer at all.
fn is_unavailable(error: &ServerError) -> bool {
    error
        .status
        .is_none_or(|status| status == 429 || status >= 500)
}

/// What a failed read of a channel says about the channel (`getMattermostChannelStateOfError`):
/// 401 is a token it no longer takes; 403 and 404 a channel out of the bot's sight.
pub(super) fn channel_state(error: &ServerError) -> ChannelState {
    match error.status {
        Some(401) => ChannelState::NotConnected,
        Some(403 | 404) => ChannelState::Unreachable,
        Some(_) => ChannelState::Unavailable,
        None => {
            tracing::error!(error = %error.message, "Mattermost could not be asked about a channel.");
            ChannelState::Unavailable
        }
    }
}

/// How adding one account went (`inviteToMattermostChannel`): for them, or for the whole channel.
pub(super) enum Invited {
    Added,
    NotInTeam,
    NotFound,
    TryAgain,
    Refused,
    Channel(ChannelState),
}

/// What a refused addition says: only the error's id tells somebody outside the team, or an
/// account that is gone, from a channel that is gone.
fn invited_of(error: &ServerError) -> Invited {
    let code = error.code.as_str();
    if is_unauthorized(error) {
        Invited::Channel(ChannelState::NotConnected)
    } else if error.status.is_some()
        && (code.ends_with(NOT_IN_TEAM_ERROR_ID_END) || code == REMOVED_FROM_TEAM_ERROR_ID)
    {
        Invited::NotInTeam
    } else if error.status.is_some()
        && (code.ends_with(NO_ACCOUNT_ERROR_ID_END) || code == DEACTIVATED_ACCOUNT_ERROR_ID)
    {
        Invited::NotFound
    } else if error.status == Some(404) {
        // Whatever else is not found is the channel, deleted since it was read.
        Invited::Channel(ChannelState::Unreachable)
    } else if is_unavailable(error) {
        Invited::TryAgain
    } else {
        tracing::debug!(
            error_code = code,
            "Mattermost refused to add somebody to a channel."
        );
        Invited::Refused
    }
}

/// What an email address may not hold to be placed in a path: white space, or what ends or escapes
/// a path segment.
fn breaks_a_path(email: &str) -> bool {
    email
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '%' | '\\'))
}

impl ChannelMembers {
    async fn mattermost_call(
        &self,
        connection: &MattermostConnection,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        self.posts
            .call_server_once(
                WorkspaceType::Mattermost,
                method,
                &connection.server_url,
                path,
                &connection.token,
                body,
            )
            .await
    }

    /// A channel's name, team, kind and state (`getChannel`).
    pub(super) async fn mattermost_channel(
        &self,
        connection: &MattermostConnection,
        channel_id: &str,
    ) -> Result<MattermostChannel, ServerError> {
        let channel = self
            .mattermost_call(
                connection,
                Method::GET,
                &format!("/api/v4/channels/{channel_id}"),
                None,
            )
            .await?;
        let id = channel["id"]
            .as_str()
            .filter(|id| is_mattermost_id(id))
            .ok_or_else(|| unreadable("a channel"))?;
        Ok(MattermostChannel {
            name: channel["name"].as_str().unwrap_or(id).to_string(),
            team_id: channel["team_id"]
                .as_str()
                .filter(|id| is_mattermost_id(id))
                .map(str::to_string),
            kind: channel["type"].as_str().unwrap_or_default().to_string(),
            is_archived: channel["delete_at"].as_f64().is_some_and(|at| at > 0.0),
        })
    }

    /// The accounts in a channel, bots and deactivated accounts among them, page by page in username
    /// order, up to `max` (`getChannelMembers`). An entry OneUptime cannot read is left out; a bot
    /// that is not in the channel is refused (403).
    pub(super) async fn mattermost_members(
        &self,
        connection: &MattermostConnection,
        channel_id: &str,
        max: usize,
    ) -> Result<Vec<MattermostAccount>, ServerError> {
        let mut members: Vec<MattermostAccount> = Vec::new();
        // A server of the customer's own answers: it cannot hold a request forever.
        for page in 0..max.div_ceil(MEMBERS_PER_PAGE) {
            let list = self
                .mattermost_call(
                    connection,
                    Method::GET,
                    &format!(
                        "/api/v4/users?in_channel={channel_id}&page={page}&per_page={MEMBERS_PER_PAGE}"
                    ),
                    None,
                )
                .await?;
            let list = list
                .as_array()
                .ok_or_else(|| unreadable("a list of people"))?;
            for member in list.iter().filter_map(account_of) {
                match members.iter_mut().find(|known| known.id == member.id) {
                    Some(known) => *known = member,
                    None => members.push(member),
                }
            }
            if list.len() < MEMBERS_PER_PAGE {
                break;
            }
        }
        members.truncate(max);
        Ok(members)
    }

    /// Who is in a channel people are about to be added to (`readMattermostMembersToAddTo`): the bot
    /// joins a public channel it is not in first, as it does before it posts. A private one stays
    /// refused: only somebody in it can add the bot.
    pub(super) async fn mattermost_members_to_add_to(
        &self,
        connection: &MattermostConnection,
        channel_id: &str,
        channel: &MattermostChannel,
        max: usize,
    ) -> Result<Vec<MattermostAccount>, ServerError> {
        match self.mattermost_members(connection, channel_id, max).await {
            Err(error) if error.status == Some(403) && channel.kind == "O" => {}
            read => return read,
        }
        self.mattermost_add(connection, channel_id, &connection.bot_user_id)
            .await?;
        self.mattermost_members(connection, channel_id, max).await
    }

    /// The account with this email address (`findUserByEmail`); none when there is none, or the
    /// server does not show people's addresses to the bot.
    pub(super) async fn mattermost_account_by_email(
        &self,
        connection: &MattermostConnection,
        email: &str,
    ) -> Result<Option<MattermostAccount>, ServerError> {
        let email = email.trim();
        if email.is_empty() || email.chars().count() > 254 || breaks_a_path(email) {
            return Ok(None);
        }
        let found = self
            .mattermost_call(
                connection,
                Method::GET,
                &format!(
                    "/api/v4/users/email/{}",
                    crate::workspace_channel_links::encode_uri_component(email)
                ),
                None,
            )
            .await;
        match found {
            Ok(user) => account_of(&user)
                .map(Some)
                .ok_or_else(|| unreadable("an account")),
            Err(error) if matches!(error.status, Some(400 | 403 | 404)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Adds an account to a channel (`inviteUserToChannelByChannelId`): Mattermost answers one in it
    /// already as one it added.
    async fn mattermost_add(
        &self,
        connection: &MattermostConnection,
        channel_id: &str,
        account_id: &str,
    ) -> Result<(), ServerError> {
        self.mattermost_call(
            connection,
            Method::POST,
            &format!("/api/v4/channels/{channel_id}/members"),
            Some(&json!({ "user_id": account_id })),
        )
        .await
        .map(|_| ())
    }

    /// Adds one account to a channel, and says how it went (`inviteToMattermostChannel`).
    pub(super) async fn mattermost_invite(
        &self,
        connection: &MattermostConnection,
        channel_id: &str,
        account_id: &str,
    ) -> Invited {
        match self
            .mattermost_add(connection, channel_id, account_id)
            .await
        {
            Ok(()) => Invited::Added,
            Err(error) => invited_of(&error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(status: u16, code: &str) -> ServerError {
        ServerError {
            status: Some(status),
            code: code.to_string(),
            message: String::new(),
        }
    }

    #[test]
    fn an_account_is_named_by_its_full_name_else_its_nickname() {
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
        let account = account_of(&json!({
            "id": id, "username": "ada", "first_name": "Ada", "last_name": "Lovelace",
            "nickname": "countess", "email": " ada@x.test ", "delete_at": 0
        }));
        assert_eq!(
            account.as_ref().map(|account| (
                account.display_name.as_str(),
                account.email.as_str(),
                account.is_deactivated
            )),
            Some(("Ada Lovelace", "ada@x.test", false))
        );
        let nickname = account_of(&json!({ "id": id, "nickname": " countess ", "delete_at": 5 }));
        assert_eq!(
            nickname.map(|account| (account.display_name, account.is_deactivated)),
            Some(("countess".to_string(), true))
        );
        assert_eq!(account_of(&json!({ "id": "not-an-id" })), None);
    }

    #[test]
    fn only_the_error_id_tells_who_mattermost_would_not_take() {
        let outcome = |error: ServerError| match invited_of(&error) {
            Invited::Added => "added",
            Invited::NotInTeam => "not-in-team",
            Invited::NotFound => "not-found",
            Invited::TryAgain => "try-again",
            Invited::Refused => "refused",
            Invited::Channel(state) => state.as_str(),
        };
        assert_eq!(outcome(refused(401, "")), "not-connected");
        assert_eq!(
            outcome(refused(404, "app.team.get_member.missing.app_error")),
            "not-in-team"
        );
        assert_eq!(
            outcome(refused(403, DEACTIVATED_ACCOUNT_ERROR_ID)),
            "not-found"
        );
        assert_eq!(
            outcome(refused(404, "store.sql_user.missing_account.const")),
            "not-found"
        );
        assert_eq!(
            outcome(refused(404, "app.channel.get.find.app_error")),
            "unreachable"
        );
        assert_eq!(outcome(refused(503, "")), "try-again");
        assert_eq!(
            outcome(ServerError {
                status: None,
                code: String::new(),
                message: String::new()
            }),
            "try-again"
        );
        assert_eq!(
            outcome(refused(403, "api.context.permissions.app_error")),
            "refused"
        );
        assert_eq!(channel_state(&refused(403, "")), ChannelState::Unreachable);
        assert_eq!(channel_state(&refused(500, "")), ChannelState::Unavailable);
    }

    #[test]
    fn an_address_that_would_break_a_path_finds_nobody() {
        assert!(breaks_a_path("a b@x.test"));
        assert!(breaks_a_path("a/b@x.test"));
        assert!(breaks_a_path("a%2F@x.test"));
        assert!(!breaks_a_path("ada+ops@x.test"));
    }

    #[test]
    fn mattermost_connection_redacts_token_in_debug() {
        let conn = MattermostConnection {
            server_url: "https://mm.example.org".to_string(),
            token: "mm-bot-token-secret-21433".to_string(),
            bot_user_id: "aaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            auth: ProjectAuth {
                id: None,
                is_broken: false,
                workspace_project_id: "team-1".to_string(),
                auth_token: "mm-auth-token-secret-21433".to_string(),
                auth_token_expires_at: None,
                misc_data: json!({}),
            },
        };
        let dbg = format!("{conn:?}");
        assert!(dbg.contains("token: \"[REDACTED]\""));
        assert!(!dbg.contains("mm-bot-token-secret-21433"));
        assert!(!dbg.contains("mm-auth-token-secret-21433"));
    }
}
