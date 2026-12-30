//! CONNECTING REPOSITORIES THAT ARE NOT ON GITHUB, FROM CODE (Node's
//! `CodeRepositoryConnector`).
//!
//! GitLab, Forgejo and Gitea (Codeberg among them) are connected with an access token: the
//! dialog sends the server's address and the token, the server asks the Git server who the
//! token is, lists the repositories it can push to, and connects the ones picked - each
//! read again from the server by its id, so nothing about a repository is taken from the
//! browser. A plain Git repository is connected by its HTTPS address, a username and a
//! password or token, checked with Git's own protocol.
//!
//! Every request to a Git server goes through the transport the connector is given: the
//! guarded one in production ([`GuardedTransport`](crate::hosts::http::GuardedTransport)).
//! A Git repository whose address OneUptime's server may not reach can still be connected,
//! when the person says so: only a Runner of the project's own on that network works in it.
//!
//! Who may connect is the route's to ask. The token is kept encrypted, on a connection
//! (`CodeRepositoryConnection`), and is never sent back.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use ou_db_pg::unused_code_connections::delete_unused_code_connections;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connections::{
    credential_hint, mark_accepted, mark_refused, read_credentials, write_credentials,
    CodeRepositoryConnection, CodeRepositoryConnectionCredentials, CONNECTION_COLUMNS,
    CONNECTION_TABLE,
};
use crate::hosts::address::{normalize_host_url, read_git_remote_url};
use crate::hosts::forgejo::ForgejoApi;
use crate::hosts::gitlab::GitLabApi;
use crate::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind, CodeHostTransport};
use crate::hosts::smart_http::GitSmartHttp;
use crate::hosts::types::{CodeHostAccount, CodeHostRepository, CodeHostRepositoryPage};
use crate::kind::CodeRepositoryType;
use crate::{js, object, table, uuid_of};

/// The table repositories are kept in.
const REPOSITORY_TABLE: &str = "CodeRepository";

/// The most repositories one connection connects at once (`MAX_REPOSITORIES_PER_CONNECT`).
pub const MAX_REPOSITORIES_PER_CONNECT: usize = 50;

/// An access token, as a person pastes one: anything longer is not one
/// (`MAX_ACCESS_TOKEN_LENGTH`).
pub const MAX_ACCESS_TOKEN_LENGTH: usize = 4096;

/// A Git username, as a person types one (`MAX_GIT_USERNAME_LENGTH`).
pub const MAX_GIT_USERNAME_LENGTH: usize = 255;

/// A short text column's length (`ColumnLength.ShortText`): a repository's own name, an
/// account's.
const SHORT_TEXT_LENGTH: usize = 100;

/// What a connection that is not the project's is answered with.
pub const CONNECTION_NOT_FOUND_MESSAGE: &str = "That connection is not one of this project's.";

/// Why a connection was not made, as the routes answer it (Node's `BadDataException` - a
/// `CodeHostHttpError` among them - and `NotFoundException`).
#[derive(Debug)]
pub enum ConnectorError {
    /// The Git server did not take what was asked of it: a 400, in its words.
    Host(CodeHostHttpError),
    /// What the request carried was not taken: a 400.
    BadData(String),
    /// Not one of the project's: a 404.
    NotFound(String),
    /// The database failed.
    Database(DbError),
}

impl fmt::Display for ConnectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(error) => f.write_str(&error.message),
            Self::BadData(message) | Self::NotFound(message) => f.write_str(message),
            Self::Database(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ConnectorError {}

impl From<CodeHostHttpError> for ConnectorError {
    fn from(error: CodeHostHttpError) -> Self {
        Self::Host(error)
    }
}

impl From<DbError> for ConnectorError {
    fn from(error: DbError) -> Self {
        Self::Database(error)
    }
}

impl From<ConnectorError> for DbError {
    fn from(error: ConnectorError) -> Self {
        match error {
            ConnectorError::Host(error) => DbError::BadData(error.message),
            ConnectorError::BadData(message) => DbError::BadData(message),
            ConnectorError::NotFound(message) => DbError::NotFound(message),
            ConnectorError::Database(error) => error,
        }
    }
}

fn bad_data<T>(message: impl Into<String>) -> Result<T, ConnectorError> {
    Err(ConnectorError::BadData(message.into()))
}

/// The repositories an existing connection or a new token reaches
/// (`CodeHostConnectionSource`).
#[derive(Clone, PartialEq, Eq)]
pub enum CodeHostConnectionSource {
    /// One of the project's connections.
    Connection(Uuid),
    /// A server's address and a token the person pasted.
    Token {
        /// GitLab, or Forgejo (which reads Gitea too).
        provider: CodeRepositoryType,
        /// The server, as OneUptime keeps its address.
        host_url: String,
        /// The token.
        token: String,
    },
}

/// The token is never printed.
impl fmt::Debug for CodeHostConnectionSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(id) => f.debug_tuple("Connection").field(id).finish(),
            Self::Token {
                provider, host_url, ..
            } => f
                .debug_struct("Token")
                .field("provider", provider)
                .field("host_url", host_url)
                .finish_non_exhaustive(),
        }
    }
}

/// The server a source names, reached (`ReachedServer`).
struct ReachedServer {
    provider: CodeRepositoryType,
    host_url: String,
    host_product: Option<String>,
    token: String,
    account: CodeHostAccount,
    connection: Option<CodeRepositoryConnection>,
}

/// A repository of the project, as the connector reads it.
#[derive(Debug, Clone)]
struct ProjectRepository {
    id: Uuid,
    name: String,
    hosted_at: CodeRepositoryType,
    organization_name: String,
    repository_name: String,
    connection_id: Option<Uuid>,
    gitlab_project_id: Option<String>,
    code_host_repository_id: Option<String>,
}

/// What [`CodeRepositoryConnector::save_repositories`] did.
#[derive(Debug, Default)]
struct Saved {
    imported: usize,
    reconnected: usize,
    ids: Vec<Uuid>,
}

/// Connects a project's repositories on GitLab, Forgejo, Gitea and Git servers.
#[derive(Clone)]
pub struct CodeRepositoryConnector {
    db: Arc<PgService>,
    transport: Arc<dyn CodeHostTransport>,
    allow_http: bool,
}

impl fmt::Debug for CodeRepositoryConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeRepositoryConnector")
            .field("transport", &self.transport)
            .field("allow_http", &self.allow_http)
            .finish_non_exhaustive()
    }
}

impl CodeRepositoryConnector {
    /// The connector writing with `db`, reaching Git servers through `transport`; a server
    /// may be named by an http address where `allow_http` (`CodeHostHttp.isHttpAllowed`).
    pub fn new(
        db: Arc<PgService>,
        transport: Arc<dyn CodeHostTransport>,
        allow_http: bool,
    ) -> Self {
        Self {
            db,
            transport,
            allow_http,
        }
    }

    /// A token-connected host: GitLab, or Forgejo, which reads Gitea too
    /// (`readTokenProvider`).
    pub fn read_token_provider(raw: Option<&Value>) -> Result<CodeRepositoryType, ConnectorError> {
        match raw.and_then(Value::as_str) {
            Some("GitLab") => Ok(CodeRepositoryType::GitLab),
            Some("Forgejo") => Ok(CodeRepositoryType::Forgejo),
            _ => bad_data("Pick where the repositories are: GitLab, or Forgejo and Gitea."),
        }
    }

    /// A token as a person pastes one (`readToken`): `what` names it in the refusals.
    pub fn read_token(raw: Option<&Value>, what: &str) -> Result<String, ConnectorError> {
        let token = js::trim(raw.and_then(Value::as_str).unwrap_or_default());
        if token.is_empty() {
            return bad_data(format!("Paste the {what}."));
        }
        if js::length(token) > MAX_ACCESS_TOKEN_LENGTH {
            return bad_data(format!("That {what} is too long to be one."));
        }
        if token.encode_utf16().any(|code| code < 33 || code == 127) {
            return bad_data(format!(
                "The {what} cannot hold spaces or line breaks. Paste it again."
            ));
        }
        Ok(token.to_string())
    }

    /// A Git username as a person types one, or `""` (`readUsername`).
    pub fn read_username(raw: Option<&Value>) -> Result<String, ConnectorError> {
        let username = js::trim(raw.and_then(Value::as_str).unwrap_or_default());
        if js::length(username) > MAX_GIT_USERNAME_LENGTH {
            return bad_data("That username is too long.");
        }
        if username
            .encode_utf16()
            .any(|code| code < 32 || code == 127 || code == u16::from(b':'))
        {
            return bad_data("A username cannot hold a colon or a line break.");
        }
        Ok(username.to_string())
    }

    /// A server's address, as OneUptime keeps it (`readHostUrl`).
    pub fn read_host_url(&self, raw: Option<&Value>) -> Result<String, ConnectorError> {
        normalize_host_url(
            raw.and_then(Value::as_str).unwrap_or_default(),
            self.allow_http,
        )
        .map_err(|error| ConnectorError::BadData(error.0))
    }

    /// The source a request names: one of the project's connections, or a server's
    /// address and a token the person pasted (`readSource`).
    pub fn read_source(
        &self,
        body: &Map<String, Value>,
    ) -> Result<CodeHostConnectionSource, ConnectorError> {
        if let Some(Value::String(connection_id)) = body.get("connectionId") {
            let connection_id = js::trim(connection_id);
            if !connection_id.is_empty() {
                return match parse_uuid(connection_id) {
                    Some(id) => Ok(CodeHostConnectionSource::Connection(id)),
                    None => bad_data(CONNECTION_NOT_FOUND_MESSAGE),
                };
            }
        }
        Ok(CodeHostConnectionSource::Token {
            provider: Self::read_token_provider(body.get("provider"))?,
            host_url: self.read_host_url(body.get("hostUrl"))?,
            token: Self::read_token(body.get("token"), "access token")?,
        })
    }

    /// Who a token is on a server - and that the server takes it - with what the server
    /// says it is (`check`).
    pub async fn check(
        &self,
        provider: CodeRepositoryType,
        host_url: &str,
        token: &str,
    ) -> Result<(CodeHostAccount, Option<String>), CodeHostHttpError> {
        if provider == CodeRepositoryType::GitLab {
            let account = GitLabApi::new(host_url, token, self.transport.clone())
                .get_account()
                .await?;
            return Ok((account, None));
        }
        let api = ForgejoApi::new(host_url, token, self.transport.clone(), None);
        let account = api.get_account().await?;
        let product = api.get_server_info().await.product;
        Ok((account, product))
    }

    /// One page of the repositories the token reaches, each marked when it is already one
    /// of the project's (`listRepositories`): `CodeHostRepositoryListJSON`.
    pub async fn list_repositories(
        &self,
        project_id: Uuid,
        source: &CodeHostConnectionSource,
        search: &str,
        page: i64,
    ) -> Result<Value, ConnectorError> {
        let server = self.reach(project_id, source).await?;
        let search = utf16_prefix(js::trim(search), 100);
        let page = page.clamp(1, 100);
        let listed: CodeHostRepositoryPage = match server.provider {
            CodeRepositoryType::GitLab => {
                self.gitlab(&server)
                    .list_repositories(&search, page)
                    .await?
            }
            _ => {
                self.forgejo(&server)
                    .list_repositories(&server.account.id, &search, page)
                    .await?
            }
        };
        let connected = self
            .connected_keys(project_id, server.provider, &server.host_url)
            .await?;
        let repositories: Vec<Value> = listed
            .repositories
            .iter()
            .map(|repository| {
                let mut listed = json!({
                    "id": repository.id,
                    "name": repository.name,
                    "ownerPath": repository.owner_path,
                    "fullName": repository.full_name,
                    "defaultBranch": repository.default_branch,
                    "webUrl": repository.web_url,
                    "isPrivate": repository.is_private,
                    "canPush": repository.can_push,
                    "isConnected": connected.contains(&repository_key(&repository.owner_path, &repository.name)),
                });
                if let (Some(description), Some(listed)) =
                    (&repository.description, listed.as_object_mut())
                {
                    listed.insert("description".to_string(), json!(description));
                }
                listed
            })
            .collect();
        let mut answer = json!({
            "account": {"login": server.account.login, "name": server.account.name},
            "hostUrl": server.host_url,
            "repositories": repositories,
            "hasMore": listed.has_more,
        });
        if let (Some(product), Some(answer)) = (&server.host_product, answer.as_object_mut()) {
            answer.insert("hostProduct".to_string(), json!(product));
        }
        Ok(answer)
    }

    /// Connects the picked repositories (the server's ids): the token's connection is kept,
    /// a new one for a new token, and each repository is read again from the server, never
    /// taken from the request (`connect`): `CodeHostConnectResultJSON`.
    pub async fn connect(
        &self,
        project_id: Uuid,
        user_id: Option<Uuid>,
        source: &CodeHostConnectionSource,
        repository_ids: &[String],
    ) -> Result<Value, ConnectorError> {
        let mut ids: Vec<String> = Vec::new();
        for id in repository_ids {
            let id = js::trim(id).to_string();
            if !id.is_empty() && js::length(&id) <= 200 && !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return bad_data("Pick at least one repository to connect.");
        }
        if ids.len() > MAX_REPOSITORIES_PER_CONNECT {
            return bad_data(format!(
                "Connect at most {MAX_REPOSITORIES_PER_CONNECT} repositories at a time."
            ));
        }
        let server = self.reach(project_id, source).await?;

        // Every repository read again from the server, by its own id.
        let mut repositories: Vec<CodeHostRepository> = Vec::new();
        let mut skipped = 0usize;
        for id in &ids {
            // A server's id for a repository is a number: nothing else is asked for.
            if !is_server_id(id) {
                skipped += 1;
                continue;
            }
            let read = match server.provider {
                CodeRepositoryType::GitLab => self.gitlab(&server).get_repository(id).await,
                _ => self.forgejo(&server).get_repository_by_id(id).await,
            };
            match read {
                // Its owner, however deeply nested its group, is kept whole; its own name
                // has to fit.
                Ok(repository)
                    if repository.can_push && js::length(&repository.name) <= SHORT_TEXT_LENGTH =>
                {
                    repositories.push(repository);
                }
                Ok(_) => skipped += 1,
                Err(error) if error.kind == CodeHostHttpErrorKind::Unauthorized => {
                    return Err(error.into());
                }
                Err(error) => {
                    tracing::debug!(
                        "Could not read repository {id} on {} to connect it: {error}",
                        server.host_url
                    );
                    skipped += 1;
                }
            }
        }
        if repositories.is_empty() {
            return bad_data("None of the picked repositories could be connected: the access token cannot push to them, or the server no longer lists them.");
        }

        let connection = match server.connection.clone() {
            Some(connection) => connection,
            None => {
                self.create_connection(NewConnection {
                    project_id,
                    user_id,
                    provider: server.provider,
                    host_url: &server.host_url,
                    host_product: server.host_product.as_deref(),
                    account_login: Some(&server.account.login),
                    credentials: CodeRepositoryConnectionCredentials {
                        token: server.token.clone(),
                        username: server.account.login.clone(),
                    },
                    is_reachable_from_server: true,
                })
                .await?
            }
        };
        let connection_id = connection.id.ok_or_else(|| {
            ConnectorError::Database(DbError::Database(
                "The connection was written without an id.".to_string(),
            ))
        })?;
        let saved = self
            .save_repositories(project_id, server.provider, &connection, &repositories)
            .await?;
        Ok(json!({
            "connectionId": connection_id.to_string(),
            "imported": saved.imported,
            "reconnected": saved.reconnected,
            "skipped": skipped + (repositories.len() - saved.ids.len()),
            "repositoryIds": saved.ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }))
    }

    /// Connects a plain Git repository by its HTTPS address, checked with Git's own
    /// protocol first; an address the server may not reach is answered with a question -
    /// connect it anyway? - unless the person already said yes
    /// (`connectGitRepository`): `GitRepositoryConnectResultJSON`.
    pub async fn connect_git_repository(
        &self,
        project_id: Uuid,
        user_id: Option<Uuid>,
        body: &Map<String, Value>,
    ) -> Result<Value, ConnectorError> {
        let connect_without_check = body.get("connectWithoutCheck") == Some(&Value::Bool(true));
        let address = read_git_remote_url(
            body.get("url").and_then(Value::as_str).unwrap_or_default(),
            self.allow_http || connect_without_check,
        )
        .map_err(|error| ConnectorError::BadData(error.0))?;
        let password = Self::read_token(body.get("password"), "password or access token")?;
        let typed = Self::read_username(body.get("username"))?;
        let username = if typed.is_empty() {
            address.username.clone().unwrap_or_default()
        } else {
            typed
        };
        // The path before its name is kept whole, as long as the address is.
        if js::length(&address.repository_name) > SHORT_TEXT_LENGTH {
            return bad_data("That repository's name is longer than OneUptime keeps.");
        }
        let existing = self
            .db
            .find_by(
                table(REPOSITORY_TABLE)?,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        "repositoryHostedAt",
                        json!(CodeRepositoryType::Git.as_str()),
                    ),
                ]),
                Some(&object([
                    ("_id", json!(true)),
                    ("repositoryUrl", json!(true)),
                ])),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let clone_url = address.clone_url.to_lowercase();
        let is_already_connected = existing.rows.iter().any(|row| {
            row.get("repositoryUrl")
                .and_then(Value::as_str)
                .is_some_and(|url| url.to_lowercase() == clone_url)
        });
        if is_already_connected {
            return bad_data(
                "This repository is connected already. Open it from Code's Repositories.",
            );
        }

        let checked = GitSmartHttp::new(
            &address.clone_url,
            if username.is_empty() {
                "git"
            } else {
                &username
            },
            &password,
            self.transport.clone(),
        )
        .get_refs()
        .await;
        let (refs, is_reachable_from_server) = match checked {
            Ok(refs) => (Some(refs), true),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotAllowed => {
                // Why, for the operator: the person is asked about the host alone.
                tracing::debug!(
                    "Could not check the Git server {} before connecting it: {error}",
                    address.host
                );
                if !connect_without_check {
                    return Ok(json!({
                        "needsConfirmation": true,
                        "message": format!("OneUptime cannot reach {}. Check the address. If the server is on a private network, connect it anyway and pick one of your own Runners on that network to work in it.", address.host),
                    }));
                }
                (None, false)
            }
            Err(error) => return Err(error.into()),
        };

        let connection = self
            .create_connection(NewConnection {
                project_id,
                user_id,
                provider: CodeRepositoryType::Git,
                host_url: &address.origin,
                host_product: None,
                account_login: Some(username.as_str()).filter(|login| !login.is_empty()),
                credentials: CodeRepositoryConnectionCredentials {
                    token: password,
                    username: if username.is_empty() {
                        "git".to_string()
                    } else {
                        username.clone()
                    },
                },
                is_reachable_from_server,
            })
            .await?;
        let repository = CodeHostRepository {
            id: String::new(),
            name: address.repository_name.clone(),
            owner_path: address.organization_name.clone(),
            full_name: if address.organization_name.is_empty() {
                address.repository_name.clone()
            } else {
                format!("{}/{}", address.organization_name, address.repository_name)
            },
            description: None,
            default_branch: refs
                .and_then(|refs| refs.default_branch)
                .unwrap_or_else(|| "main".to_string()),
            web_url: address.web_url.clone(),
            clone_url: address.clone_url.clone(),
            is_private: true,
            can_push: true,
        };
        let saved = self
            .save_repositories(
                project_id,
                CodeRepositoryType::Git,
                &connection,
                &[repository],
            )
            .await?;
        match saved.ids.first() {
            Some(id) => Ok(json!({"repositoryId": id.to_string()})),
            None => {
                delete_unused_code_connections(&self.db, project_id).await?;
                bad_data("The repository could not be connected.")
            }
        }
    }

    /// Replaces a connection's token, once the server takes the new one; the repositories
    /// that use it are connected again, if it was refused (`replaceToken`).
    pub async fn replace_token(
        &self,
        project_id: Uuid,
        connection_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ConnectorError> {
        let connection = self.find_connection(project_id, connection_id).await?;
        let connection_id = connection
            .id
            .ok_or_else(|| ConnectorError::NotFound(CONNECTION_NOT_FOUND_MESSAGE.to_string()))?;
        let provider = CodeRepositoryType::read(connection.provider.as_deref());
        let token = Self::read_token(
            body.get("token"),
            if provider == CodeRepositoryType::Git {
                "password or access token"
            } else {
                "access token"
            },
        )?;
        let previous = read_credentials(connection.credentials.as_deref());
        let mut account_login = connection
            .account_login
            .clone()
            .filter(|login| !login.is_empty());
        let mut username = previous
            .map(|previous| previous.username)
            .unwrap_or_default();

        if provider == CodeRepositoryType::Git {
            let typed = Self::read_username(body.get("username"))?;
            if !typed.is_empty() {
                username = typed.clone();
                account_login = Some(typed);
            } else if username.is_empty() {
                username = "git".to_string();
            }
            if connection.is_reachable_from_server != Some(false) {
                let repository = self
                    .db
                    .find_by(
                        table(REPOSITORY_TABLE)?,
                        object([
                            ("projectId", json!(project_id.to_string())),
                            (
                                "codeRepositoryConnectionId",
                                json!(connection_id.to_string()),
                            ),
                        ]),
                        Some(&object([
                            ("_id", json!(true)),
                            ("repositoryUrl", json!(true)),
                        ])),
                        None,
                        0,
                        1,
                        &InteractionProps::root(),
                        false,
                    )
                    .await?;
                let clone_url = repository
                    .rows
                    .first()
                    .and_then(|row| row.get("repositoryUrl"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if !clone_url.is_empty() {
                    GitSmartHttp::new(&clone_url, &username, &token, self.transport.clone())
                        .get_refs()
                        .await?;
                }
            }
        } else {
            let (account, _) = self
                .check(
                    provider,
                    connection.host_url.as_deref().unwrap_or_default(),
                    &token,
                )
                .await?;
            account_login = Some(account.login.clone());
            username = account.login;
        }

        let hint = credential_hint(&token);
        let data = object([
            (
                "credentials",
                json!(write_credentials(&CodeRepositoryConnectionCredentials {
                    token,
                    username,
                })),
            ),
            (
                "credentialHint",
                if hint.is_empty() {
                    Value::Null
                } else {
                    json!(hint)
                },
            ),
            (
                "accountLogin",
                account_login
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            ),
            ("refusedAt", Value::Null),
        ]);
        self.db
            .update_one_by_id(
                table(CONNECTION_TABLE)?,
                connection_id,
                data,
                None,
                &InteractionProps::root(),
            )
            .await?;
        // What GitLab refused the old token - a short-lived token for each fix - is asked
        // of the new one at the next fix.
        self.clear_minted_token_refusals(project_id, connection_id)
            .await;
        Ok(json!({
            "accountLogin": account_login,
            "credentialHint": hint,
        }))
    }

    /// The project's connections, for the dialog to offer again (`listConnections`):
    /// `CodeHostConnectionJSON`s.
    pub async fn list_connections(&self, project_id: Uuid) -> Result<Vec<Value>, ConnectorError> {
        let connections: Vec<CodeRepositoryConnection> = self
            .db
            .find_by(
                table(CONNECTION_TABLE)?,
                object([("projectId", json!(project_id.to_string()))]),
                Some(&object([
                    ("_id", json!(true)),
                    ("provider", json!(true)),
                    ("hostUrl", json!(true)),
                    ("hostProduct", json!(true)),
                    ("accountLogin", json!(true)),
                    ("credentialHint", json!(true)),
                    ("refusedAt", json!(true)),
                    ("isReachableFromServer", json!(true)),
                ])),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .iter()
            .map(CodeRepositoryConnection::from_row)
            .collect();
        let ids: Vec<Uuid> = connections.iter().filter_map(|c| c.id).collect();
        let counts = self
            .count_repositories_by_connection(project_id, &ids)
            .await?;
        Ok(connections
            .into_iter()
            .filter_map(|connection| {
                let id = connection.id?;
                let host_url = connection.host_url.clone().filter(|url| !url.is_empty())?;
                let mut listed = Map::new();
                listed.insert("id".to_string(), json!(id.to_string()));
                listed.insert(
                    "provider".to_string(),
                    json!(CodeRepositoryType::read(connection.provider.as_deref()).as_str()),
                );
                listed.insert("hostUrl".to_string(), json!(host_url));
                for (key, value) in [
                    ("hostProduct", &connection.host_product),
                    ("accountLogin", &connection.account_login),
                    ("credentialHint", &connection.credential_hint),
                ] {
                    if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
                        listed.insert(key.to_string(), json!(value));
                    }
                }
                listed.insert(
                    "isTokenRefused".to_string(),
                    json!(connection.refused_at.is_some()),
                );
                listed.insert(
                    "isReachableFromServer".to_string(),
                    json!(connection.is_reachable_from_server != Some(false)),
                );
                listed.insert(
                    "repositoryCount".to_string(),
                    json!(counts.get(&id).copied().unwrap_or(0)),
                );
                Some(Value::Object(listed))
            })
            .collect())
    }

    /// The server a source names, reached: its address, the token, who the token is -
    /// asked of the server now, so a refused token is said here (`reach`).
    async fn reach(
        &self,
        project_id: Uuid,
        source: &CodeHostConnectionSource,
    ) -> Result<ReachedServer, ConnectorError> {
        match source {
            CodeHostConnectionSource::Connection(connection_id) => {
                let mut connection = self
                    .find_connection(project_id, &connection_id.to_string())
                    .await?;
                let provider = CodeRepositoryType::read(connection.provider.as_deref());
                if !provider.uses_access_token() {
                    return bad_data("A Git repository's connection lists no repositories: connect another one by its address.");
                }
                let Some(credentials) = read_credentials(connection.credentials.as_deref()) else {
                    return bad_data("This connection holds no access token any more. Connect the server again with a new one.");
                };
                let host_url = connection.host_url.clone().unwrap_or_default();
                match self.check(provider, &host_url, &credentials.token).await {
                    Ok((account, product)) => {
                        mark_accepted(&self.db, &mut connection).await;
                        Ok(ReachedServer {
                            provider,
                            host_url,
                            host_product: connection
                                .host_product
                                .clone()
                                .filter(|product| !product.is_empty())
                                .or(product),
                            token: credentials.token,
                            account,
                            connection: Some(connection),
                        })
                    }
                    Err(error) => {
                        if error.is_credential_refusal() {
                            mark_refused(&self.db, &mut connection).await;
                        }
                        Err(error.into())
                    }
                }
            }
            CodeHostConnectionSource::Token {
                provider,
                host_url,
                token,
            } => {
                let (account, host_product) = self.check(*provider, host_url, token).await?;
                // A token the project already holds for this server is used as that
                // connection: one connection per token, so replacing it once replaces it
                // for every repository.
                let connection = self
                    .find_same_connection(project_id, *provider, host_url, token)
                    .await?;
                Ok(ReachedServer {
                    provider: *provider,
                    host_url: host_url.clone(),
                    host_product,
                    token: token.clone(),
                    account,
                    connection,
                })
            }
        }
    }

    /// One of the project's connections, or a 404 (`findConnection`).
    async fn find_connection(
        &self,
        project_id: Uuid,
        connection_id: &str,
    ) -> Result<CodeRepositoryConnection, ConnectorError> {
        let not_found = || ConnectorError::NotFound(CONNECTION_NOT_FOUND_MESSAGE.to_string());
        let id = parse_uuid(connection_id).ok_or_else(not_found)?;
        let found = self
            .db
            .find_by(
                table(CONNECTION_TABLE)?,
                object([
                    ("_id", json!(id.to_string())),
                    ("projectId", json!(project_id.to_string())),
                ]),
                Some(&connection_select()),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        found
            .rows
            .first()
            .map(CodeRepositoryConnection::from_row)
            .filter(|connection| connection.id.is_some())
            .ok_or_else(not_found)
    }

    /// The project's connection holding this very token for this server
    /// (`findSameConnection`).
    async fn find_same_connection(
        &self,
        project_id: Uuid,
        provider: CodeRepositoryType,
        host_url: &str,
        token: &str,
    ) -> Result<Option<CodeRepositoryConnection>, ConnectorError> {
        let found = self
            .db
            .find_by(
                table(CONNECTION_TABLE)?,
                object([
                    ("projectId", json!(project_id.to_string())),
                    ("provider", json!(provider.as_str())),
                    ("hostUrl", json!(host_url)),
                ]),
                Some(&connection_select()),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .map(CodeRepositoryConnection::from_row)
            .find(|connection| {
                read_credentials(connection.credentials.as_deref())
                    .is_some_and(|credentials| credentials.token == token)
            }))
    }

    /// Writes a connection, its credentials encrypted by the column (`createConnection`).
    async fn create_connection(
        &self,
        new: NewConnection<'_>,
    ) -> Result<CodeRepositoryConnection, ConnectorError> {
        let mut row = Map::new();
        row.insert("projectId".to_string(), json!(new.project_id.to_string()));
        row.insert("provider".to_string(), json!(new.provider.as_str()));
        row.insert("hostUrl".to_string(), json!(new.host_url));
        if let Some(product) = new.host_product.filter(|product| !product.is_empty()) {
            row.insert("hostProduct".to_string(), json!(product));
        }
        if let Some(login) = new.account_login.filter(|login| !login.is_empty()) {
            row.insert(
                "accountLogin".to_string(),
                json!(utf16_prefix(login, SHORT_TEXT_LENGTH)),
            );
        }
        row.insert(
            "credentials".to_string(),
            json!(write_credentials(&new.credentials)),
        );
        let hint = credential_hint(&new.credentials.token);
        if !hint.is_empty() {
            row.insert("credentialHint".to_string(), json!(hint));
        }
        row.insert(
            "isReachableFromServer".to_string(),
            json!(new.is_reachable_from_server),
        );
        if let Some(user_id) = new.user_id {
            row.insert("createdByUserId".to_string(), json!(user_id.to_string()));
        }
        let created = self
            .db
            .create(
                table(CONNECTION_TABLE)?,
                row,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let mut connection = CodeRepositoryConnection::from_row(&created.record);
        // What was written, as it was written: the record handed back may leave the
        // encrypted column out.
        connection.project_id = Some(new.project_id);
        connection.provider = Some(new.provider.as_str().to_string());
        connection.host_url = Some(new.host_url.to_string());
        Ok(connection)
    }

    /// Writes the repositories: new ones with GitHub's commands off, production review on
    /// where the host has pull requests, and no Runner of their own; the project's own
    /// ones from this server moved onto the connection (`saveRepositories`).
    async fn save_repositories(
        &self,
        project_id: Uuid,
        provider: CodeRepositoryType,
        connection: &CodeRepositoryConnection,
        repositories: &[CodeHostRepository],
    ) -> Result<Saved, ConnectorError> {
        let connection_id = connection.id.ok_or_else(|| {
            ConnectorError::Database(DbError::Database(
                "The connection was written without an id.".to_string(),
            ))
        })?;
        let host_url = connection.host_url.clone().unwrap_or_default();
        let existing = self.project_repositories(project_id).await?;
        let same_server = self
            .same_server_connection_ids(project_id, provider, &host_url)
            .await?;
        let mut display_names: HashSet<String> = existing
            .iter()
            .map(|repository| repository.name.to_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        let mut saved = Saved::default();

        for repository in repositories {
            let key = repository_key(&repository.owner_path, &repository.name);
            let ext_id = (!repository.id.is_empty()).then_some(repository.id.as_str());
            // The project's repository on this server: match by the host's own repository id
            // first so a renamed/moved repository keeps its existing row and settings, then by
            // owner/name for rows without a stored host id yet.
            let on_same_server = |row: &&ProjectRepository| {
                provider != CodeRepositoryType::Git
                    && row.hosted_at == provider
                    && row
                        .connection_id
                        .is_none_or(|connection| same_server.contains(&connection))
            };
            let same = ext_id
                .and_then(|id| {
                    existing.iter().find(|row| {
                        on_same_server(row)
                            && match provider {
                                CodeRepositoryType::GitLab => {
                                    row.gitlab_project_id.as_deref() == Some(id)
                                }
                                CodeRepositoryType::Forgejo => {
                                    row.code_host_repository_id.as_deref() == Some(id)
                                }
                                _ => false,
                            }
                    })
                })
                .or_else(|| {
                    existing.iter().find(|row| {
                        on_same_server(row)
                            && repository_key(&row.organization_name, &row.repository_name) == key
                    })
                });
            if let Some(same) = same {
                let mut data = Map::new();
                let reconnecting = same.connection_id != Some(connection_id);
                if reconnecting {
                    data.insert(
                        "codeRepositoryConnectionId".to_string(),
                        json!(connection_id.to_string()),
                    );
                }
                if provider == CodeRepositoryType::GitLab
                    && !repository.id.is_empty()
                    && same.gitlab_project_id.as_deref() != Some(repository.id.as_str())
                {
                    data.insert("gitLabProjectId".to_string(), json!(repository.id));
                }
                let renamed = !same
                    .organization_name
                    .eq_ignore_ascii_case(&repository.owner_path)
                    || !same.repository_name.eq_ignore_ascii_case(&repository.name);
                if renamed {
                    data.insert("organizationName".to_string(), json!(repository.owner_path));
                    data.insert("repositoryName".to_string(), json!(repository.name));
                    if !repository.web_url.is_empty() {
                        data.insert("repositoryUrl".to_string(), json!(repository.web_url));
                    }
                }
                if !data.is_empty() {
                    self.db
                        .update_one_by_id(
                            table(REPOSITORY_TABLE)?,
                            same.id,
                            data,
                            None,
                            &InteractionProps::root(),
                        )
                        .await?;
                    if reconnecting {
                        saved.reconnected += 1;
                    }
                }
                if provider == CodeRepositoryType::Forgejo
                    && !repository.id.is_empty()
                    && same.code_host_repository_id.as_deref() != Some(repository.id.as_str())
                {
                    self.set_code_host_repository_id(project_id, same.id, &repository.id)
                        .await;
                }
                saved.ids.push(same.id);
                continue;
            }

            let mut display_name = repository.name.clone();
            if display_names.contains(&display_name.to_lowercase()) {
                display_name = repository.full_name.clone();
            }
            let mut suffix = 2;
            while display_names.contains(&display_name.to_lowercase()) {
                display_name = format!("{} ({suffix})", repository.full_name);
                suffix += 1;
            }

            let mut row = Map::new();
            row.insert("projectId".to_string(), json!(project_id.to_string()));
            row.insert(
                "name".to_string(),
                json!(utf16_prefix(&display_name, SHORT_TEXT_LENGTH)),
            );
            row.insert("repositoryHostedAt".to_string(), json!(provider.as_str()));
            row.insert("organizationName".to_string(), json!(repository.owner_path));
            row.insert("repositoryName".to_string(), json!(repository.name));
            row.insert(
                "mainBranchName".to_string(),
                json!(if repository.default_branch.is_empty() {
                    "main"
                } else {
                    repository.default_branch.as_str()
                }),
            );
            row.insert(
                "codeRepositoryConnectionId".to_string(),
                json!(connection_id.to_string()),
            );
            row.insert(
                "repositoryUrl".to_string(),
                json!(if provider == CodeRepositoryType::Git {
                    &repository.clone_url
                } else {
                    &repository.web_url
                }),
            );
            if provider == CodeRepositoryType::GitLab && !repository.id.is_empty() {
                row.insert("gitLabProjectId".to_string(), json!(repository.id));
            }
            if let Some(description) = &repository.description {
                row.insert("description".to_string(), json!(description));
            }
            // Commands from comments are GitHub's: off here. Production review is on where
            // the host has pull requests to review; a Git server has none.
            row.insert("isGitHubCommandsEnabled".to_string(), json!(false));
            row.insert(
                "isProductionReviewEnabled".to_string(),
                json!(provider.has_production_review()),
            );
            match self
                .db
                .create(
                    table(REPOSITORY_TABLE)?,
                    row,
                    &InteractionProps::root(),
                    Vec::new(),
                )
                .await
            {
                Ok(created) => {
                    display_names.insert(display_name.to_lowercase());
                    saved.imported += 1;
                    if let Some(id) = uuid_of(created.record.get("_id")) {
                        if provider == CodeRepositoryType::Forgejo && !repository.id.is_empty() {
                            self.set_code_host_repository_id(project_id, id, &repository.id)
                                .await;
                        }
                        saved.ids.push(id);
                    }
                }
                Err(error) => {
                    // One repository that cannot be written does not stop the rest.
                    tracing::error!(
                        "Could not connect repository {} from {host_url} to project {project_id}:",
                        repository.full_name
                    );
                    tracing::error!("{error}");
                }
            }
        }
        Ok(saved)
    }

    async fn set_code_host_repository_id(&self, project_id: Uuid, id: Uuid, external_id: &str) {
        let Some(pool) = self.db.primary_pool() else {
            return;
        };
        if let Err(error) =
            ou_db_pg::code_repository_ids::set(pool, Some(project_id), id, external_id).await
        {
            tracing::warn!(%id, %error, "Could not persist codeHostRepositoryId on CodeRepository");
        }
    }

    /// The project's repositories, as the connector reads them.
    async fn project_repositories(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ProjectRepository>, ConnectorError> {
        let found = self
            .db
            .find_by(
                table(REPOSITORY_TABLE)?,
                object([("projectId", json!(project_id.to_string()))]),
                Some(&object([
                    ("_id", json!(true)),
                    ("name", json!(true)),
                    ("repositoryHostedAt", json!(true)),
                    ("organizationName", json!(true)),
                    ("repositoryName", json!(true)),
                    ("codeRepositoryConnectionId", json!(true)),
                    ("gitLabProjectId", json!(true)),
                ])),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let mut host_ids = match self.db.primary_pool() {
            Some(pool) => ou_db_pg::code_repository_ids::by_project(pool, project_id)
                .await
                .unwrap_or_default(),
            None => HashMap::new(),
        };
        Ok(found
            .rows
            .iter()
            .filter_map(|row| {
                let mut repo = read_project_repository(row)?;
                repo.code_host_repository_id = host_ids.remove(&repo.id);
                Some(repo)
            })
            .collect())
    }

    /// The project's connections to the same server, of the same kind
    /// (`getSameServerConnectionIds`).
    async fn same_server_connection_ids(
        &self,
        project_id: Uuid,
        provider: CodeRepositoryType,
        host_url: &str,
    ) -> Result<HashSet<Uuid>, ConnectorError> {
        let found = self
            .db
            .find_by(
                table(CONNECTION_TABLE)?,
                object([
                    ("projectId", json!(project_id.to_string())),
                    ("provider", json!(provider.as_str())),
                    ("hostUrl", json!(host_url)),
                ]),
                Some(&object([("_id", json!(true))])),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .filter_map(|row| uuid_of(row.get("_id")))
            .collect())
    }

    /// The project's repositories from a server, by owner/name (`getConnectedKeys`).
    async fn connected_keys(
        &self,
        project_id: Uuid,
        provider: CodeRepositoryType,
        host_url: &str,
    ) -> Result<HashSet<String>, ConnectorError> {
        let same_server = self
            .same_server_connection_ids(project_id, provider, host_url)
            .await?;
        if same_server.is_empty() {
            return Ok(HashSet::new());
        }
        Ok(self
            .project_repositories(project_id)
            .await?
            .into_iter()
            .filter(|repository| {
                repository.hosted_at == provider
                    && repository
                        .connection_id
                        .is_some_and(|connection| same_server.contains(&connection))
            })
            .map(|repository| {
                repository_key(&repository.organization_name, &repository.repository_name)
            })
            .collect())
    }

    /// How many of the project's repositories use each of the connections
    /// (`CodeHostAccess.countRepositoriesByConnection`).
    async fn count_repositories_by_connection(
        &self,
        project_id: Uuid,
        connection_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, usize>, ConnectorError> {
        let mut counts = HashMap::new();
        if connection_ids.is_empty() {
            return Ok(counts);
        }
        let ids: Vec<String> = connection_ids.iter().map(Uuid::to_string).collect();
        let found = self
            .db
            .find_by(
                table(REPOSITORY_TABLE)?,
                object([
                    ("projectId", json!(project_id.to_string())),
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
                &InteractionProps::root(),
                false,
            )
            .await?;
        for id in found
            .rows
            .iter()
            .filter_map(|row| uuid_of(row.get("codeRepositoryConnectionId")))
        {
            *counts.entry(id).or_insert(0) += 1;
        }
        Ok(counts)
    }

    /// Clears what GitLab refused a connection's old token
    /// (`CodeRepositoryMintedTokens.clearRefusalsOfConnection`); a write that fails is
    /// logged, as Node logs it.
    async fn clear_minted_token_refusals(&self, project_id: Uuid, connection_id: Uuid) {
        let Ok(repositories) = table(REPOSITORY_TABLE) else {
            return;
        };
        let mut update = UpdateBy::new(
            object([
                ("projectId", json!(project_id.to_string())),
                (
                    "codeRepositoryConnectionId",
                    json!(connection_id.to_string()),
                ),
                ("mintedTokenRefusedAt", json!({"_type": "NotNull"})),
            ]),
            object([("mintedTokenRefusedAt", Value::Null)]),
            InteractionProps::root(),
        );
        update.limit = 1000;
        if let Err(error) = self.db.update_by(repositories, update).await {
            tracing::error!(
                "Could not clear the minted token refusals of connection {connection_id}: {error}"
            );
        }
    }

    fn gitlab(&self, server: &ReachedServer) -> GitLabApi {
        GitLabApi::new(&server.host_url, &server.token, self.transport.clone())
    }

    fn forgejo(&self, server: &ReachedServer) -> ForgejoApi {
        ForgejoApi::new(
            &server.host_url,
            &server.token,
            self.transport.clone(),
            server.host_product.as_deref(),
        )
    }
}

/// What a new connection is written with.
struct NewConnection<'a> {
    project_id: Uuid,
    user_id: Option<Uuid>,
    provider: CodeRepositoryType,
    host_url: &'a str,
    host_product: Option<&'a str>,
    account_login: Option<&'a str>,
    credentials: CodeRepositoryConnectionCredentials,
    is_reachable_from_server: bool,
}

/// The columns a connection is read with.
fn connection_select() -> Map<String, Value> {
    CONNECTION_COLUMNS
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

fn read_project_repository(row: &PgRow) -> Option<ProjectRepository> {
    let text = |column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(ProjectRepository {
        id: uuid_of(row.get("_id"))?,
        name: text("name"),
        hosted_at: CodeRepositoryType::read(row.get("repositoryHostedAt").and_then(Value::as_str)),
        organization_name: text("organizationName"),
        repository_name: text("repositoryName"),
        connection_id: uuid_of(row.get("codeRepositoryConnectionId")),
        gitlab_project_id: row
            .get("gitLabProjectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
        code_host_repository_id: None,
    })
}

/// A repository's owner and name, as one key whatever their case (`repositoryKey`).
pub fn repository_key(owner_path: &str, name: &str) -> String {
    format!("{}/{}", owner_path.to_lowercase(), name.to_lowercase())
}

/// GitLab's project ids and Forgejo's repository ids are whole numbers, written plainly
/// (`isServerId`: `String(Number(id)) === id`).
pub fn is_server_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('0')
        && id.bytes().all(|byte| byte.is_ascii_digit())
        && id
            .parse::<u64>()
            .is_ok_and(|value| value <= 9_007_199_254_740_991)
}

/// A UUID as `ObjectID.isValidUUID` takes one.
fn parse_uuid(text: &str) -> Option<Uuid> {
    (text.len() == 36)
        .then(|| Uuid::parse_str(text).ok())
        .flatten()
}

/// The first `units` UTF-16 code units of `text` (`text.substring(0, units)`), never
/// splitting a character.
fn utf16_prefix(text: &str, units: usize) -> String {
    let mut taken = 0;
    text.chars()
        .take_while(|character| {
            taken += character.len_utf16();
            taken <= units
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_person_pastes_is_read_as_node_reads_it() {
        let token = |raw: Value| {
            CodeRepositoryConnector::read_token(Some(&raw), "access token")
                .map_err(|e| e.to_string())
        };
        assert_eq!(token(json!("  glpat-abc  ")).as_deref(), Ok("glpat-abc"));
        assert_eq!(token(json!("")), Err("Paste the access token.".to_string()));
        assert_eq!(token(json!(42)), Err("Paste the access token.".to_string()));
        assert_eq!(
            token(json!("a b")),
            Err("The access token cannot hold spaces or line breaks. Paste it again.".to_string())
        );
        assert_eq!(
            token(json!("x".repeat(4097))),
            Err("That access token is too long to be one.".to_string())
        );
        let username = |raw: Value| {
            CodeRepositoryConnector::read_username(Some(&raw)).map_err(|e| e.to_string())
        };
        assert_eq!(username(json!(" ada ")).as_deref(), Ok("ada"));
        assert_eq!(username(json!(null)).as_deref(), Ok(""));
        assert_eq!(
            username(json!("ada:pw")),
            Err("A username cannot hold a colon or a line break.".to_string())
        );
        assert_eq!(
            username(json!("a".repeat(256))),
            Err("That username is too long.".to_string())
        );
        assert_eq!(
            CodeRepositoryConnector::read_token_provider(Some(&json!("GitHub")))
                .map_err(|e| e.to_string()),
            Err("Pick where the repositories are: GitLab, or Forgejo and Gitea.".to_string())
        );
    }

    #[test]
    fn a_servers_id_is_a_whole_number_written_plainly() {
        assert!(is_server_id("42"));
        assert!(!is_server_id("042"));
        assert!(!is_server_id("0"));
        assert!(!is_server_id("1e3"));
        assert!(!is_server_id(" 5"));
        assert!(!is_server_id("9007199254740992"));
        assert!(!is_server_id("acme/app"));
    }

    #[test]
    fn names_are_cut_as_javascript_cuts_them() {
        assert_eq!(utf16_prefix("abcdef", 3), "abc");
        assert_eq!(utf16_prefix("a\u{1f600}b", 2), "a");
        assert_eq!(repository_key("Acme/Back", "App"), "acme/back/app");
    }
}
