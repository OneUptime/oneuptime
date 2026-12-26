//! A project's connection to Slack, Microsoft Teams, Mattermost or Matrix, read with its
//! token decrypted (Node's `WorkspaceProjectAuthTokenService.getProjectAuth`).

use std::fmt;

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{extract_uuid, find_table, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::workspace_user_groups::teams::TeamsConnection;

/// A project's connection to a workspace: the newest.
#[derive(Clone, PartialEq)]
pub struct ProjectAuth {
    /// The connection's row (`_id`); none for one that was never stored.
    pub id: Option<Uuid>,
    /// Whether it was marked as no longer taking posts when it was read (`brokenSince`,
    /// #12939).
    pub is_broken: bool,
    /// The workspace's own id of the project's connection (a Slack team or
    /// Enterprise organization, a Microsoft Entra tenant).
    pub workspace_project_id: String,
    /// The connection's token, decrypted.
    pub auth_token: String,
    /// When the token runs out, when it says (Microsoft Teams' Graph token).
    pub auth_token_expires_at: Option<DateTime<Utc>>,
    /// The connection's `miscData`.
    pub misc_data: Value,
}

/// The token is not printed.
impl fmt::Debug for ProjectAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectAuth")
            .field("id", &self.id)
            .field("is_broken", &self.is_broken)
            .field("workspace_project_id", &self.workspace_project_id)
            .field("auth_token_expires_at", &self.auth_token_expires_at)
            .field("misc_data", &self.misc_data)
            .finish_non_exhaustive()
    }
}

impl ProjectAuth {
    /// The connection, as the Microsoft Teams tags read it.
    pub fn teams_connection(&self, project_id: &str) -> TeamsConnection {
        TeamsConnection {
            project_id: project_id.to_string(),
            tenant_id: self.workspace_project_id.clone(),
            auth_token: self.auth_token.clone(),
            auth_token_expires_at: self.auth_token_expires_at,
            misc_data: self.misc_data.clone(),
        }
    }

    /// The connection, reaching the Microsoft Teams chat `chat_id` at `service_url`, where a
    /// message in it was sent.
    #[must_use]
    pub fn reaching_chat(mut self, chat_id: &str, service_url: &str) -> Self {
        let chat = self
            .misc_data
            .as_object_mut()
            .and_then(|data| {
                data.entry("availableChats")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
            })
            .and_then(|chats| {
                chats
                    .entry(chat_id)
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
            });
        if let Some(chat) = chat {
            chat.insert(
                "serviceUrl".to_string(),
                Value::String(service_url.to_string()),
            );
        }
        self
    }

    /// The Mattermost server's address, its bot's token and the default team.
    pub fn mattermost_credentials(&self) -> Option<(String, String, Option<String>)> {
        mattermost_credentials(&self.auth_token, &self.misc_data)
    }

    /// The Matrix homeserver's address and its bot's token.
    pub fn matrix_credentials(&self) -> Option<(String, String)> {
        matrix_credentials(&self.auth_token, &self.misc_data)
    }

    /// What the connection says under `key` (`botUserId`, `webClientUrl`): what its token says,
    /// for a Mattermost or Matrix token that is JSON naming its server beside the bot's own token,
    /// else what its `miscData` does; none for nothing or only blanks.
    pub fn connection_value(&self, key: &str) -> Option<String> {
        let token = serde_json::from_str::<Value>(&self.auth_token).ok();
        credential(token.as_ref(), &self.misc_data, key)
    }

    /// Whether the rooms OneUptime opens on this Matrix homeserver are public: only when the
    /// connection says so (`defaultRoomVisibility`).
    pub fn opens_public_matrix_rooms(&self) -> bool {
        let token = serde_json::from_str::<Value>(&self.auth_token).ok();
        credential(token.as_ref(), &self.misc_data, "defaultRoomVisibility").as_deref()
            == Some("public")
    }
}

/// The most connections of a project that are read at once: it has one to each workspace.
const MAX_CONNECTIONS: u32 = 50;

/// What is read of a connection.
fn columns() -> Map<String, Value> {
    [
        "_id",
        "authToken",
        "authTokenExpiresAt",
        "workspaceProjectId",
        "miscData",
        "workspaceType",
        "brokenSince",
    ]
    .into_iter()
    .map(|column| (column.to_string(), Value::Bool(true)))
    .collect()
}

/// The newest first.
fn newest_first() -> Map<String, Value> {
    Map::from_iter([("createdAt".to_string(), json!("DESC"))])
}

/// The project's connections, read at once, each token decrypted by `service`: the newest one to
/// each workspace, in the order of [`WorkspaceType::ALL`].
pub(crate) async fn read_project_auths(
    service: &PgService,
    project_id: &str,
) -> Result<Vec<(WorkspaceType, ProjectAuth)>, DbError> {
    let Some(table) = find_table("WorkspaceProjectAuthToken") else {
        return Ok(Vec::new());
    };
    let found = service
        .find_by(
            table,
            Map::from_iter([("projectId".to_string(), json!(project_id))]),
            Some(&columns()),
            Some(&newest_first()),
            0,
            MAX_CONNECTIONS,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(WorkspaceType::ALL
        .into_iter()
        .filter_map(|workspace| {
            let newest = found.rows.iter().find(|row| {
                row.get("workspaceType").and_then(Value::as_str) == Some(workspace.as_str())
            })?;
            Some((workspace, auth_of(newest)))
        })
        .collect())
}

/// The project's connection to `workspace_type`, its token decrypted by `service` - the
/// newest; none when there is none.
pub async fn read_project_auth(
    service: &PgService,
    project_id: &str,
    workspace_type: &str,
) -> Result<Option<ProjectAuth>, DbError> {
    let Some(table) = find_table("WorkspaceProjectAuthToken") else {
        return Ok(None);
    };
    let mut query = Map::new();
    query.insert("projectId".into(), json!(project_id));
    query.insert("workspaceType".into(), json!(workspace_type));
    let found = service
        .find_by(
            table,
            query,
            Some(&columns()),
            Some(&newest_first()),
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.first().map(auth_of))
}

fn auth_of(row: &PgRow) -> ProjectAuth {
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    ProjectAuth {
        id: row.get("_id").and_then(|id| extract_uuid(id).ok()),
        is_broken: row.get("brokenSince").is_some_and(|since| !since.is_null()),
        workspace_project_id: text("workspaceProjectId"),
        auth_token: text("authToken"),
        auth_token_expires_at: read_date(row.get("authTokenExpiresAt")),
        misc_data: row.get("miscData").cloned().unwrap_or(Value::Null),
    }
}

/// A date column as a row read through the service gives it: an ISO text,
/// or a wire date (`{"_type": "DateTime", "value": ...}`).
fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(text) => text.as_str(),
        Value::Object(wire) => wire.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// What a connection's token says under `key`, else what its `miscData` does: Mattermost's
/// and Matrix's tokens are JSON that names their server beside the bot's own token.
fn credential(token: Option<&Value>, misc_data: &Value, key: &str) -> Option<String> {
    token
        .and_then(|token| token.get(key))
        .or_else(|| misc_data.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The bot's token: the `accessToken` of a token that is JSON, else the token itself.
fn bot_token(token: Option<&Value>, auth_token: &str) -> Option<String> {
    let bot = token
        .and_then(|token| token.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| auth_token.trim());
    (!bot.is_empty()).then(|| bot.to_owned())
}

/// A Mattermost server's address, its bot's token and the connection's default team.
pub(crate) fn mattermost_credentials(
    auth_token: &str,
    misc_data: &Value,
) -> Option<(String, String, Option<String>)> {
    let token = serde_json::from_str::<Value>(auth_token).ok();
    let server = credential(token.as_ref(), misc_data, "serverUrl")?;
    let server = server.trim_end_matches('/');
    if server.is_empty() {
        return None;
    }
    Some((
        server.to_owned(),
        bot_token(token.as_ref(), auth_token)?,
        credential(token.as_ref(), misc_data, "teamId"),
    ))
}

/// A Matrix homeserver's address and its bot's token.
pub(crate) fn matrix_credentials(auth_token: &str, misc_data: &Value) -> Option<(String, String)> {
    let token = serde_json::from_str::<Value>(auth_token).ok();
    let server = credential(token.as_ref(), misc_data, "homeserverUrl")
        .or_else(|| credential(None, misc_data, "serverUrl"))?;
    let server = server.trim_end_matches('/');
    if server.is_empty() {
        return None;
    }
    Some((server.to_owned(), bot_token(token.as_ref(), auth_token)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_as_the_service_gives_them() {
        let at = read_date(Some(&json!("2026-10-14T10:00:00.000Z")));
        assert_eq!(at.map(|at| at.timestamp()), Some(1_791_972_000));
        let wire = read_date(Some(
            &json!({ "_type": "DateTime", "value": "2026-10-14T10:00:00Z" }),
        ));
        assert_eq!(wire, at);
        assert_eq!(read_date(Some(&json!(5))), None);
        assert_eq!(read_date(None), None);
    }

    #[test]
    fn a_servers_address_and_bot_are_read_from_the_token_or_beside_it() {
        let token = r#"{"serverUrl":"https://chat.acme.test/","accessToken":"bot","teamId":"t1"}"#;
        assert_eq!(
            mattermost_credentials(token, &Value::Null),
            Some((
                "https://chat.acme.test".to_string(),
                "bot".to_string(),
                Some("t1".to_string())
            ))
        );
        assert_eq!(
            mattermost_credentials("bot", &json!({ "serverUrl": "https://chat.acme.test" })),
            Some((
                "https://chat.acme.test".to_string(),
                "bot".to_string(),
                None
            ))
        );
        assert_eq!(mattermost_credentials("bot", &Value::Null), None);
        assert_eq!(
            matrix_credentials(
                "syt",
                &json!({ "homeserverUrl": "https://matrix.acme.test" })
            ),
            Some(("https://matrix.acme.test".to_string(), "syt".to_string()))
        );
        assert_eq!(
            matrix_credentials("", &json!({ "homeserverUrl": "x" })),
            None
        );
    }

    #[test]
    fn a_teams_chat_is_reached_through_the_address_its_message_was_sent_through() {
        let auth = |misc_data: Value| ProjectAuth {
            id: None,
            is_broken: false,
            workspace_project_id: "tenant".to_string(),
            auth_token: "token".to_string(),
            auth_token_expires_at: None,
            misc_data,
        };
        for before in [
            json!({}),
            json!({ "availableChats": { "a:1": { "serviceUrl": "https://old.example.com" } } }),
        ] {
            let reached = auth(before).reaching_chat("a:1", "https://smba.example.com/emea/");
            assert_eq!(
                reached.misc_data["availableChats"]["a:1"]["serviceUrl"],
                json!("https://smba.example.com/emea/")
            );
        }
        // Nothing to write to: left as it is.
        assert_eq!(
            auth(Value::Null)
                .reaching_chat("a:1", "https://smba.example.com/")
                .misc_data,
            Value::Null
        );
    }
}
