//! A repository's Git server, reached through the repository's connection (Node's
//! `CodeHostAccess.getConnectionApi`): GitLab's or Forgejo's API with the connection's
//! token, while the connection is usable - the repository's project's, of its host, with
//! credentials, and not refused - and OneUptime's server reaches the server. What each call
//! answered is settled on the connection (`callThroughConnection`): a refused token marks
//! it refused, so its repositories show as not connected, and an answer after one clears
//! that.

use std::fmt;
use std::sync::Arc;

use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connections::{
    mark_accepted, mark_refused, read_credentials, CodeRepositoryConnection, CONNECTION_COLUMNS,
    CONNECTION_TABLE,
};
use crate::hosts::address::trim_trailing_slashes;
use crate::hosts::forgejo::ForgejoApi;
use crate::hosts::gitlab::GitLabApi;
use crate::hosts::http::{CodeHostHttpError, CodeHostTransport};
use crate::kind::CodeRepositoryType;
use crate::{object, table, uuid_of};

/// The table repositories are kept in.
const REPOSITORY_TABLE: &str = "CodeRepository";

/// What of a repository its server is reached with (`CODE_HOST_REPOSITORY_SELECT`).
const REPOSITORY_COLUMNS: [&str; 8] = [
    "_id",
    "projectId",
    "repositoryHostedAt",
    "organizationName",
    "repositoryName",
    "repositoryUrl",
    "gitLabProjectId",
    "codeRepositoryConnectionId",
];

/// A repository's server, reached through its connection (`CodeHostConnectionApi`).
pub struct CodeHostConnectionApi {
    /// The repository.
    pub repository_id: Uuid,
    /// Its host: GitLab, or Forgejo (which reads Gitea too).
    pub kind: CodeRepositoryType,
    /// Where a person reads it.
    pub web_url: String,
    /// Who the connection's token is on the server.
    pub account_login: Option<String>,
    /// What the server said it is (Forgejo, Gitea, Codeberg).
    pub host_product: Option<String>,
    /// GitLab's API, for a GitLab repository.
    pub gitlab: Option<GitLabApi>,
    /// The GitLab project: its id, else its path.
    pub gitlab_project: String,
    /// Forgejo's and Gitea's API, for one of theirs.
    pub forgejo: Option<ForgejoApi>,
    /// The repository's owner path.
    pub owner: String,
    /// Its own name.
    pub name: String,
    connection: CodeRepositoryConnection,
    db: Arc<PgService>,
}

/// The token is the connection's, which is never printed.
impl fmt::Debug for CodeHostConnectionApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeHostConnectionApi")
            .field("repository_id", &self.repository_id)
            .field("kind", &self.kind)
            .field("web_url", &self.web_url)
            .field("account_login", &self.account_login)
            .field("host_product", &self.host_product)
            .field("gitlab_project", &self.gitlab_project)
            .field("owner", &self.owner)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CodeHostConnectionApi {
    /// The server of repository `repository_id`, read as OneUptime itself - or none while it
    /// cannot be reached through its connection: not GitLab's, Forgejo's or Gitea's, on no
    /// connection or one that is not usable, or on a server only a project's own Runner
    /// reaches (`getConnectionApi`).
    pub async fn for_repository(
        db: Arc<PgService>,
        transport: Arc<dyn CodeHostTransport>,
        repository_id: Uuid,
    ) -> Result<Option<Self>, DbError> {
        let root = InteractionProps::root();
        let found = db
            .find_by(
                table(REPOSITORY_TABLE)?,
                object([("_id", json!(repository_id.to_string()))]),
                Some(&select(&REPOSITORY_COLUMNS)),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?;
        let Some(repository) = found.rows.first() else {
            return Ok(None);
        };
        let kind =
            CodeRepositoryType::read(repository.get("repositoryHostedAt").and_then(Value::as_str));
        let (Some(project_id), Some(connection_id)) = (
            uuid_of(repository.get("projectId")),
            uuid_of(repository.get("codeRepositoryConnectionId")),
        ) else {
            return Ok(None);
        };
        if !kind.uses_access_token() {
            return Ok(None);
        }
        let found = db
            .find_by(
                table(CONNECTION_TABLE)?,
                object([
                    ("_id", json!(connection_id.to_string())),
                    ("projectId", json!(project_id.to_string())),
                ]),
                Some(&select(&CONNECTION_COLUMNS)),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?;
        let Some(connection) = found.rows.first().map(CodeRepositoryConnection::from_row) else {
            return Ok(None);
        };
        let Some(credentials) = read_credentials(connection.credentials.as_deref()) else {
            return Ok(None);
        };
        let is_usable = connection.id.is_some()
            && connection.project_id == Some(project_id)
            && connection.provider.as_deref() == Some(kind.as_str())
            && connection.refused_at.is_none()
            && connection.is_reachable_from_server != Some(false);
        if !is_usable {
            return Ok(None);
        }
        let host_url = connection.host_url.clone().unwrap_or_default();
        let owner = text(repository, "organizationName");
        let name = text(repository, "repositoryName");
        let repository_url = text(repository, "repositoryUrl");
        let web_url = if repository_url.is_empty() {
            format!("{host_url}/{owner}/{name}")
        } else {
            repository_url
        };
        let gitlab_project = match text(repository, "gitLabProjectId") {
            id if !id.is_empty() => id,
            _ if !owner.is_empty() && !name.is_empty() => format!("{owner}/{name}"),
            _ => String::new(),
        };
        let host_product = connection
            .host_product
            .clone()
            .filter(|product| !product.is_empty());
        Ok(Some(Self {
            repository_id,
            kind,
            web_url,
            account_login: connection
                .account_login
                .clone()
                .filter(|login| !login.is_empty()),
            gitlab: (kind == CodeRepositoryType::GitLab)
                .then(|| GitLabApi::new(&host_url, &credentials.token, transport.clone())),
            gitlab_project,
            forgejo: (kind == CodeRepositoryType::Forgejo).then(|| {
                ForgejoApi::new(
                    &host_url,
                    &credentials.token,
                    transport.clone(),
                    host_product.as_deref(),
                )
            }),
            host_product,
            owner,
            name,
            connection,
            db,
        }))
    }

    /// Settles what one call to the server answered on the connection: a refused token
    /// marks it refused, any answer clears that (`callThroughConnection`).
    pub async fn settle<T>(
        &mut self,
        answer: Result<T, CodeHostHttpError>,
    ) -> Result<T, CodeHostHttpError> {
        match &answer {
            Ok(_) => mark_accepted(&self.db, &mut self.connection).await,
            Err(error) if error.is_credential_refusal() => {
                mark_refused(&self.db, &mut self.connection).await;
            }
            Err(_) => {}
        }
        answer
    }

    /// Where a person reads the pull (or merge) request `number`, when the server answered
    /// none.
    pub fn pull_request_url(&self, number: i64) -> String {
        let path = if self.kind == CodeRepositoryType::GitLab {
            "-/merge_requests"
        } else {
            "pulls"
        };
        format!("{}/{path}/{number}", trim_trailing_slashes(&self.web_url))
    }
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

fn text(row: &PgRow, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}
