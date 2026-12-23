//! Who reads a project's code repositories and who may ask AI to work in them (Node's
//! `CodeTaskAccess`), and how each repository reaches its Git server
//! (`CodeHostAccess.getConnectionSummaries`) - what Code shows of a repository
//! (`CodeTaskAPI.toRepositoryJSON`).
//!
//! A repository is read with the reader's own permissions, labels and all, as
//! `CodeRepositoryService` reads it. Asking AI to work in one takes permission to edit it.

use std::collections::{HashMap, HashSet};

use ou_code_host::connections::{
    read_credentials, CodeRepositoryConnection, CONNECTION_COLUMNS, CONNECTION_TABLE,
};
use ou_code_host::github::binding::bound_installation_id;
use ou_code_host::hosts::address::read_azure_devops_repository;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The table repositories are kept in.
pub(crate) const REPOSITORY_TABLE: &str = "CodeRepository";

/// `CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE`.
pub const CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE: &str =
    "Repository not found, or you do not have access to it.";

/// `CODE_TASK_NOT_FOUND_MESSAGE`.
pub const CODE_TASK_NOT_FOUND_MESSAGE: &str = "Task not found, or you do not have access to it.";

/// `CODE_TASK_ASK_REFUSED_MESSAGE`.
pub const CODE_TASK_ASK_REFUSED_MESSAGE: &str = "You can read this repository's tasks. Asking AI to work in it takes permission to edit the repository - ask a Project Admin for it.";

/// How many repositories are read by id at once (`REPOSITORIES_READ_BY_ID_AT_ONCE`).
const REPOSITORIES_READ_BY_ID_AT_ONCE: usize = 500;

/// Who reads a project's code-fix runs (`AIRun`'s read permissions).
const AI_RUN_READERS: [&str; 4] = ["ProjectOwner", "ProjectAdmin", "ProjectMember", "Viewer"];

/// What Code reads of a repository (`CODE_TASK_REPOSITORY_SELECT`).
const REPOSITORY_COLUMNS: [&str; 12] = [
    "_id",
    "projectId",
    "name",
    "description",
    "repositoryHostedAt",
    "organizationName",
    "repositoryName",
    "mainBranchName",
    "repositoryUrl",
    "createdAt",
    "isProductionReviewEnabled",
    "isGitHubCommandsEnabled",
];

/// What reaching a repository's Git server reads of it (`CODE_HOST_REPOSITORY_SELECT`).
const HOST_COLUMNS: [&str; 5] = [
    "_id",
    "projectId",
    "repositoryHostedAt",
    "gitHubAppInstallationId",
    "codeRepositoryConnectionId",
];

/// The table `name`, which is in the schema this release carries.
pub(crate) fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// A select of `columns`.
pub(crate) fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

/// The id `row` holds in `key`.
pub(crate) fn uuid_at(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// The text `row` holds in `key`, when it holds some.
pub(crate) fn text_at(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// A query on `_id` naming every id of `ids`.
pub(crate) fn ids_query(ids: &[Uuid]) -> Value {
    json!({
        "_type": "Includes",
        "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
    })
}

/// A repository as Code reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Repository {
    pub(crate) id: Uuid,
    pub(crate) name: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) repository_hosted_at: Option<String>,
    pub(crate) organization_name: Option<String>,
    pub(crate) repository_name: Option<String>,
    pub(crate) main_branch_name: Option<String>,
    pub(crate) repository_url: Option<String>,
    pub(crate) is_production_review_enabled: Option<bool>,
    pub(crate) is_github_commands_enabled: Option<bool>,
}

impl Repository {
    fn from_row(row: &PgRow) -> Option<Self> {
        Some(Self {
            id: uuid_at(row, "_id")?,
            name: text_at(row, "name"),
            description: text_at(row, "description"),
            repository_hosted_at: text_at(row, "repositoryHostedAt"),
            organization_name: text_at(row, "organizationName"),
            repository_name: text_at(row, "repositoryName"),
            main_branch_name: text_at(row, "mainBranchName"),
            repository_url: text_at(row, "repositoryUrl"),
            is_production_review_enabled: row
                .get("isProductionReviewEnabled")
                .and_then(Value::as_bool),
            is_github_commands_enabled: row.get("isGitHubCommandsEnabled").and_then(Value::as_bool),
        })
    }

    /// Where it is hosted (`CodeHost.readType`).
    pub(crate) fn provider(&self) -> CodeRepositoryType {
        CodeRepositoryType::read(self.repository_hosted_at.as_deref())
    }
}

/// What Code reads of repositories, and with whose permissions.
pub(crate) struct Access<'a> {
    pub(crate) db: &'a PgService,
    pub(crate) props: &'a InteractionProps,
    pub(crate) project_id: Uuid,
}

impl Access<'_> {
    /// `findReadableRepository`: the repository, if the reader may read it.
    pub(crate) async fn find_readable_repository(
        &self,
        repository_id: Uuid,
    ) -> Result<Option<Repository>, DbError> {
        let found = self
            .db
            .find_by(
                table(REPOSITORY_TABLE)?,
                self.query([("_id", json!(repository_id.to_string()))]),
                Some(&select_of(&REPOSITORY_COLUMNS)),
                None,
                0,
                1,
                self.props,
                false,
            )
            .await?;
        Ok(found.rows.first().and_then(Repository::from_row))
    }

    /// `getReadableRepository`: the repository, or the answer that it is not there.
    pub(crate) async fn get_readable_repository(
        &self,
        repository_id: Uuid,
    ) -> Result<Repository, DbError> {
        self.find_readable_repository(repository_id)
            .await?
            .ok_or_else(|| DbError::NotFound(CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE.to_string()))
    }

    /// `listReadableRepositories`: every repository the reader may read, by name.
    pub(crate) async fn list_readable_repositories(&self) -> Result<Vec<Repository>, DbError> {
        let rows = self
            .read_all(&select_of(&REPOSITORY_COLUMNS), json!({ "name": "ASC" }))
            .await?;
        Ok(rows.iter().filter_map(Repository::from_row).collect())
    }

    /// `readReadableRepositoryIds`: the ids of every repository the reader may read.
    pub(crate) async fn readable_repository_ids(&self) -> Result<Vec<Uuid>, DbError> {
        let rows = self
            .read_all(&select_of(&["_id"]), json!({ "_id": "ASC" }))
            .await?;
        Ok(rows.iter().filter_map(|row| uuid_at(row, "_id")).collect())
    }

    /// `listReadableRepositoriesByIds`: those of `ids` the reader may read.
    pub(crate) async fn readable_repositories_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<Repository>, DbError> {
        let ids = distinct(ids);
        let mut repositories = Vec::new();
        for batch in ids.chunks(REPOSITORIES_READ_BY_ID_AT_ONCE) {
            let found = self
                .db
                .find_by(
                    table(REPOSITORY_TABLE)?,
                    self.query([("_id", ids_query(batch))]),
                    Some(&select_of(&REPOSITORY_COLUMNS)),
                    None,
                    0,
                    u32::try_from(batch.len()).unwrap_or(LIMIT_MAX),
                    self.props,
                    false,
                )
                .await?;
            repositories.extend(found.rows.iter().filter_map(Repository::from_row));
        }
        Ok(repositories)
    }

    /// `listAskableRepositoryIds`: those of `ids` the reader may ask AI to work in - may edit.
    pub(crate) async fn askable_repository_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, DbError> {
        let mut askable = HashSet::new();
        for batch in distinct(ids).chunks(REPOSITORIES_READ_BY_ID_AT_ONCE) {
            match self.editable(self.query([("_id", ids_query(batch))])).await {
                Ok(ids) => askable.extend(ids),
                Err(error) if is_refusal(&error) => return Ok(HashSet::new()),
                Err(error) => return Err(error),
            }
        }
        Ok(askable)
    }

    /// `canAskInRepository`: whether the reader may ask AI to work in the repository.
    pub(crate) async fn can_ask(&self, repository_id: Uuid) -> Result<bool, DbError> {
        if !self.props.is_root && self.props.is_read_only_credential {
            return Ok(false);
        }
        if self.props.is_root || self.props.is_master_admin {
            return Ok(true);
        }
        let query = self.query([("_id", json!(repository_id.to_string()))]);
        match self.editable(query).await {
            Ok(ids) => Ok(ids.contains(&repository_id)),
            Err(error) if is_refusal(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The repositories `query` names that the reader may edit (`ModelPermission.getUpdatableQuery`).
    async fn editable(&self, query: Map<String, Value>) -> Result<Vec<Uuid>, DbError> {
        let mut update_by = UpdateBy::new(query, PgRow::new(), self.props.clone());
        let rows = self
            .db
            .find_rows_and_hold_update_to_them(
                table(REPOSITORY_TABLE)?,
                &mut update_by,
                &select_of(&["_id"]),
            )
            .await?;
        Ok(rows.iter().filter_map(|row| uuid_at(row, "_id")).collect())
    }

    /// Every repository of the project the reader may read, page by page (`findAllBy`).
    async fn read_all(
        &self,
        select: &Map<String, Value>,
        sort: Value,
    ) -> Result<Vec<PgRow>, DbError> {
        let sort = sort.as_object().cloned().unwrap_or_default();
        let mut rows = Vec::new();
        loop {
            let found = self
                .db
                .find_by(
                    table(REPOSITORY_TABLE)?,
                    self.query([]),
                    Some(select),
                    Some(&sort),
                    u64::try_from(rows.len()).unwrap_or(u64::MAX),
                    LIMIT_MAX,
                    self.props,
                    false,
                )
                .await?;
            let read = found.rows.len();
            rows.extend(found.rows);
            if read < usize::try_from(LIMIT_MAX).unwrap_or(usize::MAX) {
                return Ok(rows);
            }
        }
    }

    /// A query on the project's repositories.
    fn query<const N: usize>(&self, entries: [(&str, Value); N]) -> Map<String, Value> {
        let mut query: Map<String, Value> = entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect();
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        query
    }
}

/// Whether `error` is the permission layer refusing, which leaves the reader unable to ask.
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::PaymentRequired(_)
            | DbError::NotFound(_)
            | DbError::Forbidden(_)
    )
}

/// `ids` without repeats, in order.
fn distinct(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
}

/// `mayReadTasksWithoutRepository`: whether the reader reads tasks asked in no repository -
/// who reads the project's code-fix runs.
pub(crate) fn may_read_tasks_without_repository(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    props
        .normalized_tenant_id()
        .is_some_and(|project| holds_any_of(props, &project, &AI_RUN_READERS))
}

/// `CallerPermission.holdsAnyOf`: an allow row for one of `permissions`, and no block row
/// without labels on any of them.
pub(crate) fn holds_any_of(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> bool {
    let rows = props
        .tenant_access(project_id)
        .map(|access| access.permissions.as_slice())
        .unwrap_or_default();
    let named = |row: &&ou_db_pg::UserPermission| permissions.contains(&row.permission.as_str());
    let is_blocked = rows
        .iter()
        .filter(named)
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_allowed = rows.iter().filter(named).any(|row| row.is_allow_row());
    is_allowed && !is_blocked
}

/// Why a repository is not reachable, or that it is (`CodeHostConnectionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionState {
    Connected,
    GitHubNotConnected,
    NoConnection,
    TokenRefused,
}

/// How a repository reaches its Git server (`CodeHostConnectionSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionSummary {
    pub(crate) connection_id: Option<Uuid>,
    pub(crate) provider: CodeRepositoryType,
    pub(crate) host_url: Option<String>,
    pub(crate) host_product: Option<String>,
    pub(crate) account_login: Option<String>,
    pub(crate) credential_hint: Option<String>,
    pub(crate) state: ConnectionState,
    pub(crate) is_reachable_from_server: bool,
}

/// `getConnectionSummaries`: how each of `repository_ids` reaches its Git server, read as
/// OneUptime itself.
pub(crate) async fn connection_summaries(
    db: &PgService,
    project_id: Uuid,
    repository_ids: &[Uuid],
) -> Result<HashMap<Uuid, ConnectionSummary>, DbError> {
    let mut summaries = HashMap::new();
    if repository_ids.is_empty() {
        return Ok(summaries);
    }
    let root = InteractionProps::root();
    let mut rows = Vec::new();
    for batch in repository_ids.chunks(REPOSITORIES_READ_BY_ID_AT_ONCE) {
        let found = db
            .find_by(
                table(REPOSITORY_TABLE)?,
                project_query(project_id, [("_id", ids_query(batch))]),
                Some(&select_of(&HOST_COLUMNS)),
                None,
                0,
                u32::try_from(batch.len()).unwrap_or(LIMIT_MAX),
                &root,
                false,
            )
            .await?;
        rows.extend(found.rows);
    }
    let needs_github = rows.iter().any(|row| {
        CodeRepositoryType::read(text_at(row, "repositoryHostedAt").as_deref())
            == CodeRepositoryType::GitHub
    });
    let bound = if needs_github {
        bound_installation_id(db, project_id).await?
    } else {
        None
    };
    let connection_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| uuid_at(row, "codeRepositoryConnectionId"))
        .collect();
    let connections = read_connections(db, project_id, &connection_ids).await?;
    for row in &rows {
        let Some(id) = uuid_at(row, "_id") else {
            continue;
        };
        let connection = uuid_at(row, "codeRepositoryConnectionId")
            .and_then(|connection_id| connections.get(&connection_id));
        summaries.insert(id, summarize(row, project_id, bound.as_deref(), connection));
    }
    Ok(summaries)
}

/// The project's connections `ids` names, by id.
async fn read_connections(
    db: &PgService,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, CodeRepositoryConnection>, DbError> {
    let ids = distinct(ids);
    let mut connections = HashMap::new();
    for batch in ids.chunks(REPOSITORIES_READ_BY_ID_AT_ONCE) {
        let found = db
            .find_by(
                table(CONNECTION_TABLE)?,
                project_query(project_id, [("_id", ids_query(batch))]),
                Some(&select_of(&CONNECTION_COLUMNS)),
                None,
                0,
                u32::try_from(batch.len()).unwrap_or(LIMIT_MAX),
                &InteractionProps::root(),
                false,
            )
            .await?;
        for row in &found.rows {
            let connection = CodeRepositoryConnection::from_row(row);
            if let Some(id) = connection.id {
                connections.insert(id, connection);
            }
        }
    }
    Ok(connections)
}

/// `CodeHostAccess.summarize`.
pub(crate) fn summarize(
    repository: &PgRow,
    project_id: Uuid,
    bound_installation_id: Option<&str>,
    connection: Option<&CodeRepositoryConnection>,
) -> ConnectionSummary {
    let provider = CodeRepositoryType::read(text_at(repository, "repositoryHostedAt").as_deref());
    if provider == CodeRepositoryType::GitHub {
        let installation = text_at(repository, "gitHubAppInstallationId");
        let is_bound =
            bound_installation_id.is_some_and(|bound| installation.as_deref() == Some(bound));
        return ConnectionSummary {
            connection_id: None,
            provider,
            host_url: None,
            host_product: None,
            account_login: None,
            credential_hint: None,
            state: if is_bound {
                ConnectionState::Connected
            } else {
                ConnectionState::GitHubNotConnected
            },
            is_reachable_from_server: true,
        };
    }
    let repository_project = uuid_at(repository, "projectId").unwrap_or(project_id);
    let usable = connection.filter(|connection| {
        connection.id.is_some()
            && connection.project_id == Some(repository_project)
            && connection.provider.as_deref() == Some(provider.as_str())
            && read_credentials(connection.credentials.as_deref()).is_some()
    });
    match usable {
        Some(connection) => ConnectionSummary {
            connection_id: connection.id,
            provider,
            host_url: connection.host_url.clone(),
            host_product: connection.host_product.clone(),
            account_login: connection.account_login.clone(),
            credential_hint: connection.credential_hint.clone(),
            state: if connection.refused_at.is_some() {
                ConnectionState::TokenRefused
            } else {
                ConnectionState::Connected
            },
            is_reachable_from_server: connection.is_reachable_from_server != Some(false),
        },
        None => ConnectionSummary {
            connection_id: None,
            provider,
            host_url: None,
            host_product: None,
            account_login: None,
            credential_hint: None,
            state: ConnectionState::NoConnection,
            is_reachable_from_server: true,
        },
    }
}

/// `countRepositoriesByConnection`: how many of the project's repositories each connection
/// reaches.
pub(crate) async fn count_repositories_by_connection(
    db: &PgService,
    project_id: Uuid,
    summaries: &HashMap<Uuid, ConnectionSummary>,
) -> Result<HashMap<Uuid, u64>, DbError> {
    let ids: Vec<Uuid> = distinct(
        &summaries
            .values()
            .filter_map(|summary| summary.connection_id)
            .collect::<Vec<_>>(),
    );
    let mut counts = HashMap::new();
    if ids.is_empty() {
        return Ok(counts);
    }
    let found = db
        .find_by(
            table(REPOSITORY_TABLE)?,
            project_query(
                project_id,
                [("codeRepositoryConnectionId", ids_query(&ids))],
            ),
            Some(&select_of(&["_id", "codeRepositoryConnectionId"])),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    for row in &found.rows {
        if let Some(id) = uuid_at(row, "codeRepositoryConnectionId") {
            *counts.entry(id).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

/// A query on the project's rows.
fn project_query<const N: usize>(
    project_id: Uuid,
    entries: [(&str, Value); N],
) -> Map<String, Value> {
    let mut query: Map<String, Value> = entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query
}

/// A host's name, as Code says it (`CodeHost.getFacts(type).name`).
fn host_name(provider: CodeRepositoryType) -> &'static str {
    provider.as_str()
}

/// `CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE`.
pub const CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE: &str = "AI can only work in a GitHub repository connected through the GitHub App, and this one is not. Connect GitHub again from Code.";

/// `CODE_TASK_REPOSITORY_CONNECTION_GONE_MESSAGE`.
pub const CODE_TASK_REPOSITORY_CONNECTION_GONE_MESSAGE: &str = "This repository is no longer connected to its Git server, so AI cannot work in it. Connect it again from Code's Repositories.";

/// `getRepositoryNotReachableMessage`.
pub(crate) fn not_reachable_message(summary: Option<&ConnectionSummary>) -> String {
    match summary {
        Some(summary) if summary.state == ConnectionState::TokenRefused => {
            let host = summary
                .host_product
                .clone()
                .unwrap_or_else(|| host_name(summary.provider).to_string());
            format!(
                "{host} refused this repository's access token, so AI cannot work in it. It may have expired: replace it on the repository's Settings page in Code."
            )
        }
        Some(summary) if summary.state == ConnectionState::NoConnection => {
            CODE_TASK_REPOSITORY_CONNECTION_GONE_MESSAGE.to_string()
        }
        _ => CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE.to_string(),
    }
}

/// `CodeTaskAPI.toRepositoryJSON`: a repository as Code shows it.
pub(crate) fn repository_json(
    repository: &Repository,
    connection: Option<&ConnectionSummary>,
    connection_use: Option<&HashMap<Uuid, u64>>,
) -> Map<String, Value> {
    let mut json = Map::new();
    json.insert("id".to_string(), json!(repository.id.to_string()));
    json.insert(
        "name".to_string(),
        json!(repository.name.clone().unwrap_or_default()),
    );
    json.insert(
        "isConnected".to_string(),
        json!(connection.is_some_and(|c| c.state == ConnectionState::Connected)),
    );
    json.insert(
        "provider".to_string(),
        json!(repository.provider().as_str()),
    );
    if let Some(connection) = connection.filter(|c| c.provider != CodeRepositoryType::GitHub) {
        let mut summary = Map::new();
        summary.insert(
            "isTokenRefused".to_string(),
            json!(connection.state == ConnectionState::TokenRefused),
        );
        summary.insert(
            "isReachableFromServer".to_string(),
            json!(connection.is_reachable_from_server),
        );
        if let Some(id) = connection.connection_id {
            summary.insert("id".to_string(), json!(id.to_string()));
            if let Some(count) = connection_use.and_then(|counts| counts.get(&id)) {
                summary.insert("repositoryCount".to_string(), json!(count));
            }
        }
        for (key, value) in [
            ("hostUrl", &connection.host_url),
            ("hostProduct", &connection.host_product),
            ("accountLogin", &connection.account_login),
            ("credentialHint", &connection.credential_hint),
        ] {
            if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
                summary.insert(key.to_string(), json!(value));
            }
        }
        json.insert("connection".to_string(), Value::Object(summary));
    }
    for (key, value) in [
        ("description", &repository.description),
        ("organizationName", &repository.organization_name),
        ("repositoryName", &repository.repository_name),
        ("mainBranchName", &repository.main_branch_name),
        ("repositoryUrl", &repository.repository_url),
    ] {
        if let Some(value) = value {
            json.insert(key.to_string(), json!(value));
        }
    }
    json.insert(
        "isProductionReviewEnabled".to_string(),
        json!(repository.is_production_review_enabled == Some(true)),
    );
    json.insert(
        "isGitHubCommandsEnabled".to_string(),
        json!(repository.is_github_commands_enabled != Some(false)),
    );
    json
}

/// `CodeTaskRepositoryList.isCodeReadable`: whether OneUptime's server reads the
/// repository's code (`isCodeReadableRepository`).
pub(crate) fn is_code_readable(
    repository: &Repository,
    summary: Option<&ConnectionSummary>,
) -> bool {
    let Some(summary) = summary else {
        return false;
    };
    if repository.organization_name.is_none()
        || repository.repository_name.is_none()
        || summary.state != ConnectionState::Connected
        || !summary.is_reachable_from_server
    {
        return false;
    }
    match summary.provider {
        CodeRepositoryType::GitHub | CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => {
            true
        }
        CodeRepositoryType::Git => repository
            .repository_url
            .as_deref()
            .is_some_and(is_azure_devops_repository),
    }
}

/// Whether `address` is an Azure DevOps Git repository's (`CodeHostUrl.readAzureDevOpsRepository`
/// reads one): its files are read through the file API beside it.
fn is_azure_devops_repository(address: &str) -> bool {
    read_azure_devops_repository(address).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository() -> Repository {
        Repository {
            id: Uuid::nil(),
            name: Some("api".to_string()),
            repository_hosted_at: Some("GitLab".to_string()),
            organization_name: Some("acme".to_string()),
            repository_name: Some("api".to_string()),
            ..Repository::default()
        }
    }

    #[test]
    fn a_repository_on_a_connected_host_shows_its_connection() {
        let connection_id = Uuid::new_v4();
        let summary = ConnectionSummary {
            connection_id: Some(connection_id),
            provider: CodeRepositoryType::GitLab,
            host_url: Some("https://gitlab.example.com".to_string()),
            host_product: None,
            account_login: Some("bot".to_string()),
            credential_hint: Some("ab12".to_string()),
            state: ConnectionState::Connected,
            is_reachable_from_server: true,
        };
        let counts = HashMap::from([(connection_id, 3)]);
        let json = repository_json(&repository(), Some(&summary), Some(&counts));
        assert_eq!(json["isConnected"], json!(true));
        assert_eq!(json["provider"], json!("GitLab"));
        assert_eq!(json["connection"]["repositoryCount"], json!(3));
        assert_eq!(json["connection"]["isTokenRefused"], json!(false));
        assert_eq!(json["isProductionReviewEnabled"], json!(false));
        assert_eq!(json["isGitHubCommandsEnabled"], json!(true));
        assert!(is_code_readable(&repository(), Some(&summary)));
    }

    #[test]
    fn a_refused_token_is_named_by_its_host() {
        let summary = ConnectionSummary {
            connection_id: None,
            provider: CodeRepositoryType::Forgejo,
            host_url: None,
            host_product: Some("Codeberg".to_string()),
            account_login: None,
            credential_hint: None,
            state: ConnectionState::TokenRefused,
            is_reachable_from_server: true,
        };
        assert!(not_reachable_message(Some(&summary)).starts_with("Codeberg refused"));
        assert_eq!(
            not_reachable_message(None),
            CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE
        );
    }

    #[test]
    fn azure_devops_addresses_are_told_apart() {
        assert!(is_azure_devops_repository(
            "https://dev.azure.com/acme/web/_git/web"
        ));
        assert!(is_azure_devops_repository(
            "https://acme.visualstudio.com/web/_git/web.git"
        ));
        assert!(!is_azure_devops_repository(
            "https://example.com/acme/web.git"
        ));
        assert!(!is_azure_devops_repository(
            "https://dev.azure.com/acme/web/_git"
        ));
        // dev.azure.com names one organization and one project, no more.
        assert!(!is_azure_devops_repository(
            "https://dev.azure.com/acme/web/more/_git/web"
        ));
    }

    #[tokio::test]
    async fn can_ask_blocks_master_admin_with_read_only_credential(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let db = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let project_id = Uuid::new_v4();
        let repo_id = Uuid::new_v4();

        let ro_admin = InteractionProps {
            is_master_admin: true,
            is_read_only_credential: true,
            is_root: false,
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::default()
        };
        assert!(
            !(Access {
                db: &db,
                project_id,
                props: &ro_admin,
            })
            .can_ask(repo_id)
            .await?
        );

        let writable_admin = InteractionProps {
            is_master_admin: true,
            is_read_only_credential: false,
            is_root: false,
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::default()
        };
        assert!(
            (Access {
                db: &db,
                project_id,
                props: &writable_admin,
            })
            .can_ask(repo_id)
            .await?
        );

        let root_props = InteractionProps {
            is_root: true,
            is_read_only_credential: true,
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::default()
        };
        assert!(
            (Access {
                db: &db,
                project_id,
                props: &root_props,
            })
            .can_ask(repo_id)
            .await?
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod coverage_tests;
