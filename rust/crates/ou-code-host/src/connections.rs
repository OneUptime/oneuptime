//! The connections a project reaches its Git servers with (Node's
//! `CodeRepositoryConnectionService`): GitLab, Forgejo and Gitea servers, and plain Git
//! repositories. Written and read only by the server, as root - by Code's connect routes,
//! and by whatever reads a repository's code or hands its token to a Runner.

use std::collections::HashSet;
use std::fmt;

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::kind::CodeRepositoryType;
use crate::{millis_text, object, table, uuid_of};

/// The table connections are kept in.
pub const CONNECTION_TABLE: &str = "CodeRepositoryConnection";

/// The table repositories are kept in, which name the connection they are reached with.
const REPOSITORY_TABLE: &str = "CodeRepository";

/// How many of a token's last characters a person is shown, to tell tokens apart.
const CREDENTIAL_HINT_LENGTH: usize = 4;

/// A token shorter than this is shown no characters at all.
const MIN_TOKEN_LENGTH_FOR_HINT: usize = 16;

/// The columns of a connection whatever reaches its server reads (Node's
/// `CONNECTION_SELECT`).
pub const CONNECTION_COLUMNS: [&str; 10] = [
    "_id",
    "projectId",
    "provider",
    "hostUrl",
    "hostProduct",
    "accountLogin",
    "credentials",
    "credentialHint",
    "refusedAt",
    "isReachableFromServer",
];

/// What a connection's credentials hold, once read: the access token, and the username
/// Git is given with it over HTTPS (a Git repository's own, or the token's account).
#[derive(Clone, PartialEq, Eq)]
pub struct CodeRepositoryConnectionCredentials {
    /// The access token, or a Git repository's password.
    pub token: String,
    /// The username Git signs in with.
    pub username: String,
}

impl fmt::Debug for CodeRepositoryConnectionCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeRepositoryConnectionCredentials")
            .field("token", &"[REDACTED]")
            .field("username", &self.username)
            .finish()
    }
}

/// A connection as read with [`CONNECTION_COLUMNS`].
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CodeRepositoryConnection {
    /// Its id.
    pub id: Option<Uuid>,
    /// The project it is of.
    pub project_id: Option<Uuid>,
    /// The host it reaches (`CodeRepositoryType`'s value).
    pub provider: Option<String>,
    /// The server's address.
    pub host_url: Option<String>,
    /// What the server said it is: "Forgejo", "Gitea" or "Codeberg".
    pub host_product: Option<String>,
    /// The account the token acts as.
    pub account_login: Option<String>,
    /// The credentials as stored, decrypted: see [`read_credentials`].
    pub credentials: Option<String>,
    /// The last characters of the token, shown to tell tokens apart.
    pub credential_hint: Option<String>,
    /// When the server refused the token.
    pub refused_at: Option<DateTime<Utc>>,
    /// Whether OneUptime's server reaches the Git server, rather than only a Runner on its
    /// network.
    pub is_reachable_from_server: Option<bool>,
}

impl fmt::Debug for CodeRepositoryConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeRepositoryConnection")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("provider", &self.provider)
            .field("host_url", &self.host_url)
            .field("host_product", &self.host_product)
            .field("account_login", &self.account_login)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "[REDACTED]"),
            )
            .field("credential_hint", &self.credential_hint)
            .field("refused_at", &self.refused_at)
            .field("is_reachable_from_server", &self.is_reachable_from_server)
            .finish()
    }
}

impl CodeRepositoryConnection {
    /// The connection `row` holds, as read with [`CONNECTION_COLUMNS`].
    pub fn from_row(row: &PgRow) -> Self {
        let text = |column: &str| row.get(column).and_then(Value::as_str).map(str::to_string);
        Self {
            id: uuid_of(row.get("_id")),
            project_id: uuid_of(row.get("projectId")),
            provider: text("provider"),
            host_url: text("hostUrl"),
            host_product: text("hostProduct"),
            account_login: text("accountLogin"),
            credentials: text("credentials"),
            credential_hint: text("credentialHint"),
            refused_at: row
                .get("refusedAt")
                .and_then(Value::as_str)
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&Utc)),
            is_reachable_from_server: row.get("isReachableFromServer").and_then(Value::as_bool),
        }
    }
}

/// The connection `connection_id` of `project_id`, as OneUptime reads it - or `None` when
/// the project has no such connection (Node's `CodeHostAccess.readConnections` for one).
pub async fn read_connection(
    db: &PgService,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Option<CodeRepositoryConnection>, DbError> {
    let select = CONNECTION_COLUMNS
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    let found = db
        .find_by(
            table(CONNECTION_TABLE)?,
            object([
                ("_id", json!(connection_id.to_string())),
                ("projectId", json!(project_id.to_string())),
            ]),
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.first().map(CodeRepositoryConnection::from_row))
}

/// The credentials as stored: one JSON text, encrypted by the column.
pub fn write_credentials(credentials: &CodeRepositoryConnectionCredentials) -> String {
    json!({
        "token": credentials.token,
        "username": credentials.username,
    })
    .to_string()
}

/// The credentials a connection holds, or `None` when it holds none that can be read -
/// which reads as not connected, never as a token of "".
pub fn read_credentials(stored: Option<&str>) -> Option<CodeRepositoryConnectionCredentials> {
    let parsed: Value = serde_json::from_str(stored.filter(|stored| !stored.is_empty())?).ok()?;
    let value = parsed.as_object()?;
    let token = value
        .get("token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())?;
    Some(CodeRepositoryConnectionCredentials {
        token: token.to_string(),
        username: value
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// The last characters of a token, to tell one token from another on the page without
/// showing it - none for a short one, whose last characters would be too much of it.
/// Counted as JavaScript counts a string's length: in UTF-16 code units.
pub fn credential_hint(token: &str) -> String {
    let units: Vec<u16> = token.encode_utf16().collect();
    if units.len() < MIN_TOKEN_LENGTH_FOR_HINT {
        return String::new();
    }
    String::from_utf16_lossy(&units[units.len() - CREDENTIAL_HINT_LENGTH..])
}

/// The server refused the connection's token (401 or 403 to a request it would otherwise
/// answer): its repositories are not connected until the token is replaced or taken
/// again. Written only when it changes; a write that fails is logged, as Node logs it.
pub async fn mark_refused(db: &PgService, connection: &mut CodeRepositoryConnection) {
    let Some(id) = connection.id.filter(|_| connection.refused_at.is_none()) else {
        return;
    };
    let now = Utc::now();
    let data = object([("refusedAt", json!(millis_text(&now)))]);
    match update(db, id, data).await {
        Ok(()) => connection.refused_at = Some(now),
        Err(error) => {
            tracing::error!("Could not mark code repository connection {id} as refused:");
            tracing::error!("{error}");
        }
    }
}

/// The server took the connection's token again. Written only when it changes; a write
/// that fails is logged, as Node logs it.
pub async fn mark_accepted(db: &PgService, connection: &mut CodeRepositoryConnection) {
    let Some(id) = connection.id.filter(|_| connection.refused_at.is_some()) else {
        return;
    };
    match update(db, id, object([("refusedAt", Value::Null)])).await {
        Ok(()) => connection.refused_at = None,
        Err(error) => {
            tracing::error!("Could not clear the refusal of code repository connection {id}:");
            tracing::error!("{error}");
        }
    }
}

/// Writes `data` into the connection `id`, as OneUptime.
async fn update(db: &PgService, id: Uuid, data: PgRow) -> Result<(), DbError> {
    let props = InteractionProps::root();
    db.update_one_by_id(table(CONNECTION_TABLE)?, id, data, None, &props)
        .await
        .map(|_| ())
}

/// A project's connections no repository uses any more: deleted, so a token nobody needs
/// is not kept. Called once repositories are deleted. A delete that fails is logged, as
/// Node logs it, and the others go on; returns how many were deleted.
pub async fn delete_unused_connections(db: &PgService, project_id: Uuid) -> Result<usize, DbError> {
    let props = InteractionProps::root();
    let project = json!(project_id.to_string());
    let connections: Vec<Uuid> = db
        .find_by(
            table(CONNECTION_TABLE)?,
            object([("projectId", project.clone())]),
            Some(&object([("_id", json!(true))])),
            None,
            0,
            LIMIT_MAX,
            &props,
            false,
        )
        .await?
        .rows
        .iter()
        .filter_map(|row| uuid_of(row.get("_id")))
        .collect();

    if connections.is_empty() {
        return Ok(0);
    }

    let ids: Vec<String> = connections.iter().map(Uuid::to_string).collect();
    let used: HashSet<Uuid> = db
        .find_by(
            table(REPOSITORY_TABLE)?,
            object([
                ("projectId", project),
                (
                    "codeRepositoryConnectionId",
                    json!({"_type": "Includes", "value": ids}),
                ),
            ]),
            Some(&object([
                ("_id", json!(true)),
                ("codeRepositoryConnectionId", json!(true)),
            ])),
            None,
            0,
            LIMIT_MAX,
            &props,
            false,
        )
        .await?
        .rows
        .iter()
        .filter_map(|row| uuid_of(row.get("codeRepositoryConnectionId")))
        .collect();

    let mut deleted = 0;
    for id in connections.into_iter().filter(|id| !used.contains(id)) {
        match db
            .delete_one_by_id(table(CONNECTION_TABLE)?, id, false, &props)
            .await
        {
            Ok(_) => deleted += 1,
            Err(error) => {
                tracing::error!("Could not delete unused code repository connection {id}:");
                tracing::error!("{error}");
            }
        }
    }
    Ok(deleted)
}

/// Whether a connection is of a provider that has connections at all: GitLab, Forgejo
/// and Git. A GitHub repository is reached through the GitHub App instead.
pub fn is_connection_provider(provider: Option<&str>) -> bool {
    matches!(
        provider.and_then(CodeRepositoryType::from_known),
        Some(CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo | CodeRepositoryType::Git)
    )
}
