//! Who is in a Matrix room, and inviting somebody into one, by the project's bot (Node's
//! `MatrixUtil` calls the channel card makes). Somebody is the Matrix account they connected:
//! a homeserver tells nobody's account by an email address.

use ou_db_pg::workspace_messaging::WorkspaceType;
use reqwest::Method;
use serde_json::{json, Value};
use std::fmt;

use super::{ChannelMembers, ChannelState};
use crate::workspace_bot_posts::ServerError;
use crate::workspace_channel_links::{encode_uri_component, is_matrix_room_id};
use crate::workspace_connection::ProjectAuth;

/// What a project's Matrix connection holds that the card needs.
#[derive(Clone)]
pub(super) struct MatrixConnection {
    homeserver_url: String,
    token: String,
    pub(super) bot_user_id: String,
    /// The Matrix web client the project's links open rooms on, when it names one.
    pub(super) web_client_url: Option<String>,
}

impl fmt::Debug for MatrixConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MatrixConnection")
            .field("homeserver_url", &self.homeserver_url)
            .field("token", &"[REDACTED]")
            .field("bot_user_id", &self.bot_user_id)
            .field("web_client_url", &self.web_client_url)
            .finish()
    }
}

impl MatrixConnection {
    /// The connection a project's stored one is; none for one OneUptime cannot read
    /// (`MatrixConnection.fromAuthToken`).
    pub(super) fn of(auth: &ProjectAuth) -> Option<Self> {
        let (homeserver_url, token) = auth.matrix_credentials()?;
        let bot_user_id = auth
            .connection_value("botUserId")
            .filter(|id| is_matrix_user_id(id))?;
        Some(Self {
            homeserver_url,
            token,
            bot_user_id,
            web_client_url: auth.connection_value("webClientUrl"),
        })
    }
}

/// A Matrix user id, `@localpart:server_name` (`MatrixConnection.isMatrixUserId`): no white
/// space, no path traversal.
pub(super) fn is_matrix_user_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('@') else {
        return false;
    };
    let Some((local, server)) = rest.split_once(':') else {
        return false;
    };
    let (host, port) = match server.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (server, None),
    };
    (1..=200).contains(&local.len())
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'=' | b'-'))
        && !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && port.is_none_or(|port| {
            (1..=5).contains(&port.len()) && port.bytes().all(|byte| byte.is_ascii_digit())
        })
        && !value.contains("..")
}

/// A Matrix room id a room is read or invited into by (`MatrixConnection.isMatrixRoomId`).
pub(super) fn is_room_id(value: &str) -> bool {
    is_matrix_room_id(value) && !value.contains("..")
}

/// The part of a user id before its server (`extractLocalpart`): `@ada:example.org` is `ada`.
pub(super) fn localpart(user_id: &str) -> String {
    let trimmed = user_id.trim();
    let Some(rest) = trimmed.strip_prefix('@') else {
        return trimmed.to_string();
    };
    match rest.find(':') {
        Some(at) if at > 0 => rest[..at].to_string(),
        _ => rest.to_string(),
    }
}

/// Somebody in a room (`MatrixJoinedMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MatrixMember {
    pub(super) user_id: String,
    pub(super) display_name: Option<String>,
}

/// A token the homeserver no longer takes (`isUnauthorizedError`).
fn is_unauthorized(error: &ServerError) -> bool {
    error.status.is_some()
        && (error.status == Some(401)
            || error.code == "M_UNKNOWN_TOKEN"
            || error.code == "M_MISSING_TOKEN")
}

/// What a failed read of a room says about it (`getMatrixChannelStateOfError`).
pub(super) fn channel_state(error: &ServerError) -> ChannelState {
    if is_unauthorized(error) {
        return ChannelState::NotConnected;
    }
    if error.status.is_some()
        && (matches!(error.status, Some(403 | 404))
            || error.code == "M_FORBIDDEN"
            || error.code == "M_NOT_FOUND")
    {
        return ChannelState::Unreachable;
    }
    if error.status.is_none() {
        tracing::error!(error = %error.message, "the Matrix homeserver could not be asked about a room");
    }
    ChannelState::Unavailable
}

/// How inviting one account went (`inviteToMatrixChannel`).
pub(super) enum Invited {
    Added,
    TryAgain,
    Refused,
    Channel(ChannelState),
}

impl ChannelMembers {
    async fn matrix_call(
        &self,
        connection: &MatrixConnection,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        self.posts
            .call_server_once(
                WorkspaceType::Matrix,
                method,
                &connection.homeserver_url,
                path,
                &connection.token,
                body,
            )
            .await
    }

    /// Who is in a room now (`getRoomMembers`): its joined members, each with the name they show.
    pub(super) async fn matrix_members(
        &self,
        connection: &MatrixConnection,
        room_id: &str,
    ) -> Result<Vec<MatrixMember>, ServerError> {
        let answer = self
            .matrix_call(
                connection,
                Method::GET,
                &format!(
                    "/_matrix/client/v3/rooms/{}/joined_members",
                    encode_uri_component(room_id)
                ),
                None,
            )
            .await?;
        let Some(joined) = answer["joined"].as_object() else {
            return Ok(Vec::new());
        };
        Ok(joined
            .iter()
            .filter(|(user_id, _)| is_matrix_user_id(user_id))
            .map(|(user_id, info)| MatrixMember {
                user_id: user_id.clone(),
                display_name: info["display_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string),
            })
            .collect())
    }

    /// A room's name (`getRoomName`): its `m.room.name`, else its canonical alias; none when it has
    /// neither, or they cannot be read.
    pub(super) async fn matrix_room_name(
        &self,
        connection: &MatrixConnection,
        room_id: &str,
    ) -> Option<String> {
        for (event, key) in [("m.room.name", "name"), ("m.room.canonical_alias", "alias")] {
            let state = self
                .matrix_call(
                    connection,
                    Method::GET,
                    &format!(
                        "/_matrix/client/v3/rooms/{}/state/{event}",
                        encode_uri_component(room_id)
                    ),
                    None,
                )
                .await;
            if let Some(name) = state.ok().and_then(|state| {
                state[key]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
            }) {
                return Some(name);
            }
        }
        None
    }

    /// Invites one account into a room, and says how it went (`inviteToMatrixChannel`). The bot is
    /// in it already, and so is whoever the homeserver says is.
    pub(super) async fn matrix_invite(
        &self,
        connection: &MatrixConnection,
        room_id: &str,
        account_id: &str,
    ) -> Invited {
        if account_id == connection.bot_user_id {
            return Invited::Added;
        }
        let invited = self
            .matrix_call(
                connection,
                Method::POST,
                &format!(
                    "/_matrix/client/v3/rooms/{}/invite",
                    encode_uri_component(room_id)
                ),
                Some(&json!({ "user_id": account_id })),
            )
            .await;
        let Err(error) = invited else {
            return Invited::Added;
        };
        if error.status == Some(403) && error.message.to_lowercase().contains("already in the room")
        {
            return Invited::Added;
        }
        if is_unauthorized(&error) {
            return Invited::Channel(ChannelState::NotConnected);
        }
        let Some(status) = error.status else {
            return Invited::TryAgain;
        };
        if status == 404 || error.code == "M_NOT_FOUND" {
            return Invited::Channel(ChannelState::Unreachable);
        }
        if status == 429 || error.code == "M_LIMIT_EXCEEDED" || status >= 500 {
            return Invited::TryAgain;
        }
        tracing::debug!(error_code = %error.code, status, "Matrix refused to invite somebody to a room.");
        Invited::Refused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_matrix_user_id_names_a_localpart_and_a_server() {
        assert!(is_matrix_user_id("@ada:example.org"));
        assert!(is_matrix_user_id("@ada.l_1=x-y:matrix.example.org:8448"));
        assert!(!is_matrix_user_id("ada:example.org"));
        assert!(!is_matrix_user_id("@ada lovelace:example.org"));
        assert!(!is_matrix_user_id("@ada:exa..mple.org"));
        assert!(!is_matrix_user_id("@:example.org"));
        assert!(!is_matrix_user_id("@ada:example.org:123456"));
        assert!(is_room_id("!room:example.org"));
        assert!(!is_room_id("!ro..om:example.org"));
        assert_eq!(localpart(" @ada:example.org "), "ada");
        assert_eq!(localpart("@ada"), "ada");
        assert_eq!(localpart("ada"), "ada");
    }

    #[test]
    fn each_refusal_says_what_it_says_of_the_room() {
        let refused = |status: Option<u16>, code: &str| ServerError {
            status,
            code: code.to_string(),
            message: String::new(),
        };
        assert_eq!(
            channel_state(&refused(Some(401), "")),
            ChannelState::NotConnected
        );
        assert_eq!(
            channel_state(&refused(Some(400), "M_UNKNOWN_TOKEN")),
            ChannelState::NotConnected
        );
        assert_eq!(
            channel_state(&refused(Some(403), "M_FORBIDDEN")),
            ChannelState::Unreachable
        );
        assert_eq!(
            channel_state(&refused(Some(502), "")),
            ChannelState::Unavailable
        );
        assert_eq!(channel_state(&refused(None, "")), ChannelState::Unavailable);
    }

    #[test]
    fn matrix_connection_redacts_token_in_debug() {
        let conn = MatrixConnection {
            homeserver_url: "https://matrix.example.org".to_string(),
            token: "syt_matrix_secret_21433".to_string(),
            bot_user_id: "@bot:example.org".to_string(),
            web_client_url: None,
        };
        let dbg = format!("{conn:?}");
        assert!(dbg.contains("token: \"[REDACTED]\""));
        assert!(!dbg.contains("syt_matrix_secret_21433"));
    }
}
