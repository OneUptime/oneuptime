//! WHAT A RECORDED CHANGE SHIPPED: the repository a deploy's commit lives in, and the commits
//! since the deploy before it - or that one commit and the pull or merge requests it came from -
//! with the files they touched (Node's `get_change_details` code lookup:
//! `Common/Server/Utils/AI/Toolbox/ChangeTools.ts` `readChangeCode` and `findChangeRepository`,
//! with `CodeHostCommits.parseRepositoryAddress`, `.isSameRepository` and `.isRepositoryAt`,
//! `GitHubCommits.parseRepositoryName`, and the readable repositories of
//! `CodeTools.findCodeToolRepositories`).
//!
//! Every read of a repository is the caller's own: only a repository they may read, whose code
//! OneUptime reads now, is ever opened - GitHub's through the installation bound to the project,
//! any other host's through its connection. A change the repository cannot be found or read for
//! is described with why its commits are not.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use ou_code_host::github::binding::bound_installation_id;
use ou_code_host::hosts::address::{read_azure_devops_repository, trim_trailing_slashes};
use ou_code_host::hosts::types::is_commit_sha;
// What a change's code is told in, for whoever lists it.
pub use ou_code_host::hosts::types::{
    CodeHostCommitFile, CodeHostCommitRange, CodeHostCommitSummary, CodeHostPullRequestSummary,
};
pub use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map};
use uuid::Uuid;

use crate::code_host_commits::{CodeHostCommitReader, CodeHostCommits};
use crate::code_task::access::{
    connection_summaries, ids_query, select_of, table, text_at, uuid_at, ConnectionState,
};
use crate::code_task::readiness::{resolve_by_name, ResolvableRepository};

/// The longest an address may be: longer is no repository's (`MAX_ADDRESS_LENGTH`).
const MAX_ADDRESS_LENGTH: usize = 2000;

/// The most characters of an owner's or a repository's name GitHub's addresses are read with.
const MAX_GITHUB_NAME_LENGTH: usize = 100;

/// The forms GitHub's addresses start with (`GITHUB_URL`).
const GITHUB_ADDRESS_STARTS: [&str; 6] = [
    "https://github.com/",
    "http://github.com/",
    "https://www.github.com/",
    "http://www.github.com/",
    "git@github.com:",
    "ssh://git@github.com/",
];

/// The repositories the caller may read are read with the columns every reader of one may
/// read: the installation a repository's token is minted from is read by fewer people.
const READABLE_COLUMNS: [&str; 9] = [
    "_id",
    "projectId",
    "name",
    "organizationName",
    "repositoryName",
    "mainBranchName",
    "repositoryHostedAt",
    "repositoryUrl",
    "description",
];

/// Where a repository is, as an address names it (`RepositoryAddress`): its server when the
/// address says which, and its path - the owner's path and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryAddress {
    /// Its server, in lower case: `github.com`, `gitlab.example.com`.
    pub host: Option<String>,
    /// `owner/name`, or a group's path and the name on GitLab.
    pub path: String,
}

/// Whether `c` may be in an owner's or a repository's name on GitHub (`[A-Za-z0-9_.-]`).
fn is_github_name_character(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// Whether `name` is an owner's or a repository's name as GitHub's addresses are read.
fn is_github_name(name: &str) -> bool {
    (1..=MAX_GITHUB_NAME_LENGTH).contains(&name.len()) && name.chars().all(is_github_name_character)
}

/// `GitHubCommits.parseRepositoryName`: the owner and the name of a repository an address names
/// on github.com - `https://github.com/owner/name`, `git@github.com:owner/name.git`, or a bare
/// `owner/name` - as GitHub's pattern reads it.
fn github_repository_name(text: &str) -> Option<(String, String)> {
    let rest = GITHUB_ADDRESS_STARTS
        .iter()
        .find_map(|start| text.strip_prefix(start))
        .unwrap_or(text);
    let (owner, rest) = rest.split_once('/')?;
    // `([A-Za-z0-9_.-]{1,100}?)(?:\.git)?\/?$`: one slash at most at the end, and the shortest
    // name that leaves `.git` or nothing before it.
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let name = rest
        .strip_suffix(".git")
        .filter(|name| is_github_name(name))
        .unwrap_or(rest);
    (is_github_name(owner) && is_github_name(name)).then(|| (owner.to_string(), name.to_string()))
}

/// `CodeHostCommits.parseRepositoryAddress`: where the repository an address names is, or none
/// for an address that names no repository. GitHub's forms are read as GitHub's pattern reads
/// them; any other is read as a URL, or as `git@host:path`.
pub fn parse_repository_address(value: Option<&str>) -> Option<RepositoryAddress> {
    let text = value.unwrap_or_default().trim();
    if text.is_empty() || text.encode_utf16().count() > MAX_ADDRESS_LENGTH {
        return None;
    }
    if let Some((owner, name)) = github_repository_name(text) {
        // A full address is GitHub's; a bare "owner/name" says no server.
        let is_bare = !text.contains("://") && !text.contains('@');
        return Some(RepositoryAddress {
            host: (!is_bare).then(|| "github.com".to_string()),
            path: format!("{owner}/{name}"),
        });
    }
    let (host, path) = if text.contains("://") {
        let url = url::Url::parse(text).ok()?;
        (
            url.host_str().unwrap_or_default().to_lowercase(),
            url.path().to_string(),
        )
    } else {
        // The scp-like form: git@host:path/to/repository.git.
        let at = text.find('@').filter(|at| *at > 0)?;
        let colon = text[at + 1..]
            .find(':')
            .map(|colon| at + 1 + colon)
            .filter(|colon| *colon > at + 1)?;
        (
            text[at + 1..colon].to_lowercase(),
            text[colon + 1..].to_string(),
        )
    };
    let mut segments: Vec<String> = trim_trailing_slashes(&path)
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(ToString::to_string)
        .collect();
    if segments.len() < 2 || host.is_empty() {
        return None;
    }
    let last = segments.pop()?;
    let last = match last.to_lowercase().ends_with(".git") {
        true => last[..last.len() - 4].to_string(),
        false => last,
    };
    if last.is_empty() {
        return None;
    }
    segments.push(last);
    Some(RepositoryAddress {
        host: Some(match host.as_str() {
            "www.github.com" => "github.com".to_string(),
            _ => host,
        }),
        path: segments.join("/"),
    })
}

/// `CodeHostCommits.isSameRepository`: whether two addresses name the same repository - the same
/// path, in any case, on the same server when both say which.
pub fn is_same_repository(first: &RepositoryAddress, second: &RepositoryAddress) -> bool {
    if first.path.to_lowercase() != second.path.to_lowercase() {
        return false;
    }
    match (&first.host, &second.host) {
        (Some(first), Some(second)) => first == second,
        _ => true,
    }
}

/// A repository connected to OneUptime, as the code tools read it (`CodeRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeToolRepository {
    /// Its id.
    pub id: Uuid,
    /// What the project calls it.
    pub name: Option<String>,
    /// Its owner's path.
    pub organization_name: Option<String>,
    /// Its name on its host.
    pub repository_name: Option<String>,
    /// Its host.
    pub hosted_at: CodeRepositoryType,
    /// The address it is cloned by.
    pub repository_url: Option<String>,
    /// The branch its code is read on when none is named.
    pub main_branch_name: Option<String>,
    /// What the project says of it.
    pub description: Option<String>,
    /// The GitHub App installation a GitHub repository was connected through.
    pub github_app_installation_id: Option<String>,
}

impl CodeToolRepository {
    /// `owner/name`, as a person reads it.
    pub fn full_name(&self) -> String {
        format!(
            "{}/{}",
            self.organization_name.as_deref().unwrap_or_default(),
            self.repository_name.as_deref().unwrap_or_default()
        )
    }

    /// `CodeHostCommits.isRepositoryAt`: whether this is the repository `address` names - its
    /// owner's path and its name, and for an address on github.com a GitHub repository, as one
    /// anywhere else is not.
    pub fn is_at(&self, address: &RepositoryAddress) -> bool {
        if self.full_name().to_lowercase() != address.path.to_lowercase() {
            return false;
        }
        let is_on_github = self.hosted_at == CodeRepositoryType::GitHub;
        match address.host.as_deref() {
            Some("github.com") => is_on_github,
            Some(_) => !is_on_github,
            None => true,
        }
    }

    fn from_row(row: &ou_db_pg::PgRow) -> Option<Self> {
        Some(Self {
            id: uuid_at(row, "_id")?,
            name: text_at(row, "name"),
            organization_name: text_at(row, "organizationName"),
            repository_name: text_at(row, "repositoryName"),
            hosted_at: CodeRepositoryType::read(text_at(row, "repositoryHostedAt").as_deref()),
            repository_url: text_at(row, "repositoryUrl"),
            main_branch_name: text_at(row, "mainBranchName"),
            description: text_at(row, "description"),
            github_app_installation_id: None,
        })
    }
}

/// `CodeHost.canReadRepositoryCode`: whether OneUptime reads a repository's files where it
/// reaches it - on a host whose API it reads them through, and in a Git repository on Azure
/// DevOps. Any other Git repository is read for its branches only.
fn reads_code_of(provider: CodeRepositoryType, repository_url: Option<&str>) -> bool {
    match provider {
        CodeRepositoryType::GitHub | CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => {
            true
        }
        CodeRepositoryType::Git => repository_url
            .and_then(read_azure_devops_repository)
            .is_some(),
    }
}

/// `findReadableRepositories` (no allowance): the project's repositories `props` may read whose
/// code OneUptime reads now - a GitHub one through the installation the project is bound to,
/// any other through its connection while it is connected and on a server OneUptime may reach.
/// Never a plain Git repository, whose files have no API to be read through.
pub async fn readable_code_repositories(
    db: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<CodeToolRepository>, DbError> {
    Ok(code_tool_repositories(db, project_id, props, None)
        .await?
        .readable)
}

/// What the code tools may say of a project's repositories (`CodeToolRepositories`): the ones
/// whose code OneUptime reads now, and beside them the plain Git repositories the same read
/// found, so the tools can say why those are not read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeToolRepositories {
    /// Those whose code is read ([`readable_code_repositories`]).
    pub readable: Vec<CodeToolRepository>,
    /// The plain Git repositories: their branches are read, never their files.
    pub plain_git: Vec<CodeToolRepository>,
}

/// `findCodeToolRepositories` (no allowance): the readable repositories `props` may read, and
/// the plain Git ones - of the project, or the one `repository_id` names.
pub async fn code_tool_repositories(
    db: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    repository_id: Option<Uuid>,
) -> Result<CodeToolRepositories, DbError> {
    let mut query = Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]);
    if let Some(id) = repository_id {
        query.insert("_id".to_string(), json!(id.to_string()));
    }
    let found = db
        .find_by(
            table("CodeRepository")?,
            query,
            Some(&select_of(&READABLE_COLUMNS)),
            None,
            0,
            LIMIT_MAX,
            props,
            false,
        )
        .await?;
    let mut repositories: Vec<CodeToolRepository> = found
        .rows
        .iter()
        .filter_map(CodeToolRepository::from_row)
        .collect();
    add_installation_ids(db, project_id, &mut repositories).await?;

    let is_plain_git = |repository: &CodeToolRepository| {
        repository.hosted_at == CodeRepositoryType::Git
            && !reads_code_of(
                CodeRepositoryType::Git,
                repository.repository_url.as_deref(),
            )
    };
    let plain_git: Vec<CodeToolRepository> = repositories
        .iter()
        .filter(|repository| is_plain_git(repository))
        .cloned()
        .collect();
    let others: Vec<&CodeToolRepository> = repositories
        .iter()
        .filter(|repository| {
            repository.hosted_at != CodeRepositoryType::GitHub && !is_plain_git(repository)
        })
        .collect();
    let summaries = connection_summaries(
        db,
        project_id,
        &others
            .iter()
            .map(|repository| repository.id)
            .collect::<Vec<_>>(),
    )
    .await?;
    let readable_others: Vec<CodeToolRepository> = others
        .into_iter()
        .filter(|repository| {
            summaries.get(&repository.id).is_some_and(|summary| {
                summary.state == ConnectionState::Connected
                    && summary.is_reachable_from_server
                    && reads_code_of(summary.provider, repository.repository_url.as_deref())
            })
        })
        .cloned()
        .collect();

    let github: Vec<CodeToolRepository> = repositories
        .iter()
        .filter(|repository| {
            repository.hosted_at == CodeRepositoryType::GitHub
                && repository.github_app_installation_id.is_some()
        })
        .cloned()
        .collect();
    if github.is_empty() {
        return Ok(CodeToolRepositories {
            readable: readable_others,
            plain_git,
        });
    }
    // The one place that proves a row's installation is the project's: another tenant's
    // repositories are never read through an installation a row merely names.
    let bound = bound_installation_id(db, project_id).await?;
    let mut readable: Vec<CodeToolRepository> = github
        .into_iter()
        .filter(|repository| {
            let is_bound = bound.is_some()
                && repository.github_app_installation_id.as_deref() == bound.as_deref();
            if !is_bound {
                tracing::error!(
                    repository = %repository.id,
                    project = %project_id,
                    "a code repository is left out of the AI code tools: its GitHub App installation is not bound to the project"
                );
            }
            is_bound
        })
        .collect();
    readable.extend(readable_others);
    Ok(CodeToolRepositories {
        readable,
        plain_git,
    })
}

/// `addInstallationIds`: the installation each repository was connected through, read as
/// OneUptime itself.
async fn add_installation_ids(
    db: &PgService,
    project_id: Uuid,
    repositories: &mut [CodeToolRepository],
) -> Result<(), DbError> {
    if repositories.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let found = db
        .find_by(
            table("CodeRepository")?,
            Map::from_iter([
                ("_id".to_string(), ids_query(&ids)),
                ("projectId".to_string(), json!(project_id.to_string())),
            ]),
            Some(&select_of(&["_id", "gitHubAppInstallationId"])),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let installation_of: HashMap<Uuid, Option<String>> = found
        .rows
        .iter()
        .filter_map(|row| {
            Some((
                uuid_at(row, "_id")?,
                text_at(row, "gitHubAppInstallationId"),
            ))
        })
        .collect();
    for repository in repositories {
        repository.github_app_installation_id =
            installation_of.get(&repository.id).cloned().flatten();
    }
    Ok(())
}

/// `CodeRepositoryService.resolveRepositoryForException` with no stack trace: the repository
/// named like the service, else the project's only one - none when nothing resolves.
pub async fn repository_named_by_service(
    db: &PgService,
    project_id: Uuid,
    service_name: Option<&str>,
) -> Result<Option<Uuid>, DbError> {
    let mut sort = Map::new();
    sort.insert("_id".to_string(), json!("ASC"));
    let found = db
        .find_by(
            table("CodeRepository")?,
            Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]),
            Some(&select_of(&[
                "_id",
                "name",
                "organizationName",
                "repositoryName",
            ])),
            Some(&sort),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let repositories: Vec<ResolvableRepository> = found
        .rows
        .iter()
        .filter_map(|row| {
            Some(ResolvableRepository {
                id: uuid_at(row, "_id")?,
                name: text_at(row, "name").unwrap_or_default(),
                organization_name: text_at(row, "organizationName").unwrap_or_default(),
                repository_name: text_at(row, "repositoryName").unwrap_or_default(),
            })
        })
        .collect();
    Ok(resolve_by_name(service_name, &repositories))
}

/// What a change says of the code it shipped (`ChangeEventFields`'s part of it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeCodeFields {
    /// The commit it shipped.
    pub commit_sha: Option<String>,
    /// The repository's address.
    pub repository_url: Option<String>,
    /// The environment it went to.
    pub environment: Option<String>,
}

/// `isPreviousDeployOf`: whether an earlier change of a service can be the deploy before this
/// one, the base a compare starts from - another commit, in the same environment and the same
/// repository whenever both name theirs. A staging deploy is not what production ran before, and
/// another repository's commit is not in this one.
pub fn is_previous_deploy_of(current: &ChangeCodeFields, earlier: &ChangeCodeFields) -> bool {
    let current_sha = current
        .commit_sha
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let earlier_sha = earlier
        .commit_sha
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    // The same commit, also when one of them is abbreviated.
    if earlier_sha.is_empty()
        || (!current_sha.is_empty()
            && (current_sha.starts_with(&earlier_sha) || earlier_sha.starts_with(&current_sha)))
    {
        return false;
    }
    if let (Some(current), Some(earlier)) = (&current.environment, &earlier.environment) {
        if current.to_lowercase() != earlier.to_lowercase() {
            return false;
        }
    }
    if let (Some(current), Some(earlier)) = (&current.repository_url, &earlier.repository_url) {
        let is_same = match (
            parse_repository_address(Some(current)),
            parse_repository_address(Some(earlier)),
        ) {
            (Some(current), Some(earlier)) => is_same_repository(&current, &earlier),
            _ => current.trim().to_lowercase() == earlier.trim().to_lowercase(),
        };
        if !is_same {
            return false;
        }
    }
    true
}

/// The repository a change's commits were read from (`ChangeRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRepository {
    /// Its owner's path.
    pub owner: String,
    /// Its name.
    pub name: String,
    /// Its host: GitLab's merge requests are listed as such.
    pub provider: CodeRepositoryType,
}

/// What a change's commit shipped (`ChangeCode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeCode {
    /// The repository.
    pub repository: ChangeRepository,
    /// The commit of the service's previous deploy, when one was found and compared.
    pub base_commit_sha: Option<String>,
    /// The previous deploy's commit, when the host could not compare it with this one.
    pub uncompared_base_commit_sha: Option<String>,
    /// The commits from the previous deploy's to this one, and their files.
    pub range: Option<CodeHostCommitRange>,
    /// This commit alone, when there was nothing to compare it with.
    pub commit: Option<CodeHostCommitSummary>,
    /// Its files.
    pub files: Vec<CodeHostCommitFile>,
    /// The pull or merge requests it came from.
    pub pull_requests: Vec<CodeHostPullRequestSummary>,
}

/// A change's repository, opened to read its commits, or why it cannot be.
pub enum OpenedChangeRepository {
    /// Its commits can be read.
    Opened(Box<ChangeRepositoryReader>),
    /// Why they are not listed, said to whoever asked.
    Note(String),
}

/// A change's repository and its history.
pub struct ChangeRepositoryReader {
    name: ChangeRepository,
    host_name: &'static str,
    reader: Box<dyn CodeHostCommitReader>,
}

impl std::fmt::Debug for OpenedChangeRepository {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Opened(reader) => f.debug_tuple("Opened").field(reader).finish(),
            Self::Note(note) => f.debug_tuple("Note").field(note).finish(),
        }
    }
}

impl std::fmt::Debug for ChangeRepositoryReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeRepositoryReader")
            .field("name", &self.name)
            .field("host_name", &self.host_name)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ChangeCodeLookup<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeCodeLookup")
            .field("commits", self.commits)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

static CODE_HOST_COMMITS: OnceLock<Arc<CodeHostCommits>> = OnceLock::new();

/// Installs the server's commit-history reader (once, at boot) so `get_change_details` can
/// fetch shipped commits and PRs for connected repositories in autonomous and interactive runs.
pub fn install_code_host_commits(commits: Arc<CodeHostCommits>) -> bool {
    CODE_HOST_COMMITS.set(commits).is_ok()
}

/// The server's installed commit-history reader, when installed at boot.
pub fn installed_code_host_commits() -> Option<Arc<CodeHostCommits>> {
    CODE_HOST_COMMITS.get().cloned()
}

/// The repositories a change's commits may be read from, for a caller.
#[derive(Clone, Copy)]
pub struct ChangeCodeLookup<'a> {
    /// Where repositories and their connections are read.
    pub db: &'a PgService,
    /// What their histories are opened with.
    pub commits: &'a CodeHostCommits,
    /// The caller's project.
    pub project_id: Uuid,
    /// The caller.
    pub props: &'a InteractionProps,
}

impl ChangeCodeLookup<'_> {
    /// `findChangeRepository`: the repository a change's commit lives in - the one its
    /// repository URL names, else the one its service's name resolves to - of those the caller
    /// may read, and `commits` too.
    async fn find_repository(
        &self,
        fields: &ChangeCodeFields,
        service_name: Option<&str>,
    ) -> Result<Option<CodeToolRepository>, DbError> {
        let mut readable = readable_code_repositories(self.db, self.project_id, self.props).await?;
        readable.retain(|repository| self.commits.may_read(repository.id));
        if readable.is_empty() {
            return Ok(None);
        }
        if let Some(named) = parse_repository_address(fields.repository_url.as_deref()) {
            return Ok(readable
                .into_iter()
                .find(|repository| repository.is_at(&named)));
        }
        let Some(resolved) =
            repository_named_by_service(self.db, self.project_id, service_name).await?
        else {
            return Ok(None);
        };
        Ok(readable
            .into_iter()
            .find(|repository| repository.id == resolved))
    }

    /// The first half of `readChangeCode`: the change's repository, opened - or why its commits
    /// are not listed.
    pub async fn open(
        &self,
        fields: &ChangeCodeFields,
        service_name: Option<&str>,
    ) -> Result<OpenedChangeRepository, DbError> {
        let head = fields.commit_sha.as_deref().unwrap_or_default();
        if !is_commit_sha(head) {
            return Ok(OpenedChangeRepository::Note(format!(
                "The change names {} as its commit, which is not a commit SHA, so its commits are not read.",
                serde_json::Value::String(head.to_string())
            )));
        }
        let repository = self.find_repository(fields, service_name).await?;
        let Some(repository) = repository.filter(|repository| {
            repository.organization_name.is_some() && repository.repository_name.is_some()
        }) else {
            return Ok(OpenedChangeRepository::Note(
                "No repository connected to OneUptime that you may read matches this change, so the commits it shipped are not listed.".to_string(),
            ));
        };
        let host_name = repository.hosted_at.as_str();
        let full_name = repository.full_name();
        // A Git server has no API OneUptime reads commits through.
        if repository.hosted_at == CodeRepositoryType::Git {
            return Ok(OpenedChangeRepository::Note(format!(
                "The change's repository, {full_name}, is on a Git server, which has no API OneUptime reads commits through, so the commits it shipped are not listed."
            )));
        }
        let reader: Option<Box<dyn CodeHostCommitReader>> = match repository.hosted_at {
            // `findReadableRepositories` proved its installation is the project's.
            CodeRepositoryType::GitHub => repository
                .github_app_installation_id
                .as_deref()
                .and_then(|installation| {
                    self.commits.github_reader(
                        installation,
                        repository.organization_name.as_deref().unwrap_or_default(),
                        repository.repository_name.as_deref().unwrap_or_default(),
                    )
                })
                .map(|reader| Box::new(reader) as Box<dyn CodeHostCommitReader>),
            _ => self
                .commits
                .open_for_repository(self.project_id, repository.id)
                .await?
                .map(|reader| Box::new(reader) as Box<dyn CodeHostCommitReader>),
        };
        let Some(reader) = reader else {
            return Ok(OpenedChangeRepository::Note(format!(
                "The change's repository, {full_name}, is not reached through its {host_name} connection now, so the commits it shipped are not listed."
            )));
        };
        Ok(OpenedChangeRepository::Opened(Box::new(
            ChangeRepositoryReader {
                name: ChangeRepository {
                    owner: repository.organization_name.unwrap_or_default(),
                    name: repository.repository_name.unwrap_or_default(),
                    provider: repository.hosted_at,
                },
                host_name,
                reader,
            },
        )))
    }
}

impl ChangeRepositoryReader {
    /// The second half of `readChangeCode`: what `head` shipped - the commits from `base`, the
    /// previous deploy's commit, when the host compares the two; else `head` alone with the
    /// pull or merge requests it came from - or why it could not be read.
    pub async fn read(&self, base: Option<&str>, head: &str) -> Result<ChangeCode, String> {
        let mut uncompared_base = None;
        if let Some(base) = base.filter(|base| is_commit_sha(base)) {
            match self.reader.compare_range(base, head).await {
                Ok(range) => {
                    return Ok(ChangeCode {
                        repository: self.name.clone(),
                        base_commit_sha: Some(base.to_string()),
                        uncompared_base_commit_sha: None,
                        range: Some(range),
                        commit: None,
                        files: Vec::new(),
                        pull_requests: Vec::new(),
                    });
                }
                // The previous commit is not in this repository, or was force-pushed away.
                Err(error) => {
                    tracing::debug!(%error, "get_change_details: could not compare the previous deploy's commit with this one");
                    uncompared_base = Some(base.to_string());
                }
            }
        }
        let (commit, pull_requests) = tokio::join!(
            self.reader.commit_and_files(head),
            self.reader.pull_requests_for_commit(head)
        );
        match (commit, pull_requests) {
            (Ok((commit, files)), Ok(pull_requests)) => Ok(ChangeCode {
                repository: self.name.clone(),
                base_commit_sha: None,
                uncompared_base_commit_sha: uncompared_base,
                range: None,
                commit: Some(commit),
                files,
                pull_requests,
            }),
            (Err(error), _) | (_, Err(error)) => {
                tracing::debug!(%error, "get_change_details: commits not read");
                Err(format!(
                    "The commits this change shipped could not be read from {}.",
                    self.host_name
                ))
            }
        }
    }
}

#[cfg(test)]
#[path = "change_code_tests.rs"]
mod extra_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn address(host: Option<&str>, path: &str) -> RepositoryAddress {
        RepositoryAddress {
            host: host.map(ToString::to_string),
            path: path.to_string(),
        }
    }

    #[test]
    fn an_address_is_read_as_node_reads_it() {
        for (text, expected) in [
            (
                "https://github.com/acme/api",
                Some(address(Some("github.com"), "acme/api")),
            ),
            (
                "https://www.github.com/acme/api.git/",
                Some(address(Some("github.com"), "acme/api")),
            ),
            (
                "git@github.com:acme/api.git",
                Some(address(Some("github.com"), "acme/api")),
            ),
            (
                "ssh://git@github.com/acme/api",
                Some(address(Some("github.com"), "acme/api")),
            ),
            ("acme/api", Some(address(None, "acme/api"))),
            ("acme/.git", Some(address(None, "acme/.git"))),
            ("acme/api.git.git", Some(address(None, "acme/api.git"))),
            (
                "https://GitLab.Example.com/group/sub/api.git",
                Some(address(Some("gitlab.example.com"), "group/sub/api")),
            ),
            (
                "git@gitlab.example.com:group/api.GIT",
                Some(address(Some("gitlab.example.com"), "group/api")),
            ),
            ("https://gitlab.example.com/api", None),
            ("https://gitlab.example.com/group/.git", None),
            ("@host:a/b", None),
            ("git@:a/b", None),
            ("not an address", None),
            ("", None),
        ] {
            assert_eq!(parse_repository_address(Some(text)), expected, "{text}");
        }
        assert_eq!(parse_repository_address(Some(&"a/".repeat(1001))), None);
    }

    #[test]
    fn two_addresses_name_one_repository_on_one_server() {
        let github = address(Some("github.com"), "Acme/API");
        assert!(is_same_repository(&github, &address(None, "acme/api")));
        assert!(is_same_repository(
            &github,
            &address(Some("github.com"), "acme/api")
        ));
        assert!(!is_same_repository(
            &github,
            &address(Some("gitlab.com"), "acme/api")
        ));
        assert!(!is_same_repository(&github, &address(None, "acme/web")));
    }

    #[test]
    fn a_repository_is_at_the_address_on_its_own_host() {
        let repository = |hosted_at| CodeToolRepository {
            id: Uuid::nil(),
            name: None,
            organization_name: Some("Acme".to_string()),
            repository_name: Some("api".to_string()),
            hosted_at,
            repository_url: None,
            main_branch_name: None,
            description: None,
            github_app_installation_id: None,
        };
        let github = repository(CodeRepositoryType::GitHub);
        let gitlab = repository(CodeRepositoryType::GitLab);
        let on_github = address(Some("github.com"), "acme/API");
        let elsewhere = address(Some("gitlab.example.com"), "acme/api");
        let bare = address(None, "acme/api");
        assert!(github.is_at(&on_github) && !gitlab.is_at(&on_github));
        assert!(!github.is_at(&elsewhere) && gitlab.is_at(&elsewhere));
        assert!(github.is_at(&bare) && gitlab.is_at(&bare));
        assert!(!github.is_at(&address(None, "acme/web")));
    }

    #[test]
    fn the_deploy_before_is_another_commit_of_the_same_environment_and_repository() {
        let fields = |sha: &str, environment: Option<&str>, url: Option<&str>| ChangeCodeFields {
            commit_sha: Some(sha.to_string()).filter(|sha| !sha.is_empty()),
            repository_url: url.map(ToString::to_string),
            environment: environment.map(ToString::to_string),
        };
        let current = fields(
            "abcdef1234567",
            Some("production"),
            Some("https://github.com/acme/api"),
        );
        assert!(is_previous_deploy_of(
            &current,
            &fields(
                "1234567",
                Some("Production"),
                Some("git@github.com:acme/api.git")
            )
        ));
        assert!(is_previous_deploy_of(
            &current,
            &fields("1234567", None, None)
        ));
        // The same commit, abbreviated; no commit; another environment or repository.
        assert!(!is_previous_deploy_of(
            &current,
            &fields("abcdef1", None, None)
        ));
        assert!(!is_previous_deploy_of(&current, &fields("", None, None)));
        assert!(!is_previous_deploy_of(
            &current,
            &fields("1234567", Some("staging"), None)
        ));
        assert!(!is_previous_deploy_of(
            &current,
            &fields("1234567", None, Some("https://github.com/acme/web"))
        ));
        // Addresses that are no repository's are compared as written.
        let odd = fields("abcdef1234567", None, Some("Somewhere "));
        assert!(is_previous_deploy_of(
            &odd,
            &fields("1234567", None, Some("somewhere"))
        ));
        assert!(!is_previous_deploy_of(
            &odd,
            &fields("1234567", None, Some("elsewhere"))
        ));
    }

    #[test]
    fn code_is_read_on_hosts_with_an_api_and_in_git_on_azure_devops() {
        assert!(reads_code_of(CodeRepositoryType::GitHub, None));
        assert!(reads_code_of(CodeRepositoryType::GitLab, None));
        assert!(reads_code_of(CodeRepositoryType::Forgejo, None));
        assert!(!reads_code_of(
            CodeRepositoryType::Git,
            Some("https://git.example.com/acme/api.git")
        ));
        assert!(reads_code_of(
            CodeRepositoryType::Git,
            Some("https://dev.azure.com/acme/web/_git/api")
        ));
    }
}
