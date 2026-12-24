//! HOW CODE'S PAGES READ A REPOSITORY FROM ITS GIT SERVER (Node's `CodeHostReader`): its
//! branches' names, for the person picking the one a task starts from, whether a picked one is
//! there, and the files it holds, for a stack frame's link to its source.
//!
//! One reader, whatever the host: GitHub through the GitHub App's installation the project is
//! bound to, with a token for that one repository's contents; GitLab, Forgejo, Gitea and a
//! plain Git server through the repository's connection. It is made only for a repository
//! whose connection is usable, and that OneUptime's server reaches.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ou_code_host::allowance::{
    allows_any_code_repository, is_code_repository_allowed, CodeRepositoryAllowance,
    EVERY_CODE_REPOSITORY,
};
use ou_code_host::code_owners::{code_owners_search_paths, parse_code_owners, CodeOwnersFile};
use ou_code_host::github::app::code::CodeReader;
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::github::binding::bound_installation_id;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::types::CodeHostBranchNames;
use ou_code_host::hosts::writes::CodeHostFileContent;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, PgService};
use parking_lot::Mutex;
use serde_json::json;
use uuid::Uuid;

use super::access::Repository;
use crate::change_code::CodeToolRepository;
use crate::code_changes::seen::git_blob_sha;
use crate::code_fix::pull_request_opener::CodeHosts;

/// How long a repository's list of files is kept (`TREE_CACHE_SECONDS`).
const TREE_KEPT_FOR: Duration = Duration::from_secs(60 * 60);

/// The most lists of files kept: a page of frames reads a handful of repositories.
const MAX_TREES_KEPT: usize = 64;

/// A repository's files, by path.
pub type Tree = Arc<Vec<String>>;

/// The lists of files read lately, so a page that asks for the same repositories again asks
/// no Git server. Whoever reads one was let into the repository first.
#[derive(Debug, Default)]
pub(crate) struct TreeCache {
    trees: Mutex<HashMap<(Uuid, String), (Instant, Tree)>>,
}

impl TreeCache {
    fn get(&self, key: &(Uuid, String)) -> Option<Tree> {
        let mut trees = self.trees.lock();
        trees.retain(|_, (read_at, _)| read_at.elapsed() < TREE_KEPT_FOR);
        trees.get(key).map(|(_, tree)| Arc::clone(tree))
    }

    fn keep(&self, key: (Uuid, String), tree: Tree) {
        let mut trees = self.trees.lock();
        if trees.len() >= MAX_TREES_KEPT {
            let oldest = trees
                .iter()
                .min_by_key(|(_, (read_at, _))| *read_at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                trees.remove(&oldest);
            }
        }
        trees.insert(key, (Instant::now(), tree));
    }
}

/// A file of a repository, as a code tool reads it (`CodeHostFileContent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeFile {
    /// Its text.
    pub content: String,
    /// Its version, by its git blob: as the host names it, or worked out from the text where
    /// the host does not say.
    pub blob_sha: String,
    /// What it was read at: the commit asked for, or the branch.
    pub reference: String,
}

impl CodeFile {
    fn new(file: CodeHostFileContent, reference: &str) -> Self {
        Self {
            blob_sha: file
                .blob_sha
                .unwrap_or_else(|| git_blob_sha(&file.content, None)),
            content: file.content,
            reference: reference.to_string(),
        }
    }
}

/// Why a repository could not be read, for whoever runs the server: the person is told to try
/// again, in the route's words.
#[derive(Debug)]
pub(crate) struct NotRead(pub(crate) String);

impl std::fmt::Display for NotRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn not_read(error: impl std::fmt::Display) -> NotRead {
    NotRead(error.to_string())
}

enum Host<'a> {
    GitHub(CodeReader<'a>),
    Connection(Box<CodeHostConnectionApi>),
}

/// One repository's reader.
pub(crate) struct HostReader<'a> {
    host: Host<'a>,
    repository_id: Uuid,
    trees: &'a TreeCache,
}

/// What repositories' branches and files are read with: GitHub's through the OneUptime GitHub
/// App, every other's through its connection; and the lists of files read lately.
#[derive(Clone)]
pub struct RepositoryReaders {
    db: Arc<PgService>,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
    trees: Arc<TreeCache>,
    /// The repositories the code tools read with them.
    allowance: CodeRepositoryAllowance,
}

impl std::fmt::Debug for RepositoryReaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepositoryReaders")
            .field("github_app", &self.github_app)
            .field("code_hosts", &self.code_hosts)
            .finish_non_exhaustive()
    }
}

impl RepositoryReaders {
    /// Readers whose repositories are in `db`, which reach no Git server until told how.
    pub fn new(db: Arc<PgService>) -> Self {
        Self {
            db,
            github_app: None,
            code_hosts: None,
            trees: Arc::default(),
            allowance: EVERY_CODE_REPOSITORY,
        }
    }

    /// These readers for a run whose AI rules allow `allowance`: the code tools read, and name,
    /// no other repository.
    #[must_use]
    pub(crate) fn held_to(&self, allowance: CodeRepositoryAllowance) -> Self {
        Self {
            allowance,
            ..self.clone()
        }
    }

    /// Whether the code tools may read, and name, the repository `id`.
    pub(crate) fn may_read(&self, id: Uuid) -> bool {
        is_code_repository_allowed(Some(&self.allowance), Some(&json!(id.to_string())))
    }

    /// Whether they may read any repository at all.
    pub(super) fn may_read_any(&self) -> bool {
        allows_any_code_repository(Some(&self.allowance))
    }

    /// Reads GitHub's repositories through the GitHub App `app`.
    #[must_use]
    pub fn with_github_app(mut self, app: Arc<GitHubApp>) -> Self {
        self.github_app = Some(app);
        self
    }

    /// Reads the repositories of GitLab, Forgejo, Gitea and Git servers through their
    /// connections, with `code_hosts`.
    #[must_use]
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// The database service the repositories are read through.
    pub fn service(&self) -> &Arc<PgService> {
        &self.db
    }

    /// The GitHub App GitHub's repositories are read through, when this server has one.
    pub(crate) fn github_app(&self) -> Option<&Arc<GitHubApp>> {
        self.github_app.as_ref()
    }

    /// What the repositories of GitLab, Forgejo, Gitea and Git servers are read through.
    pub(crate) fn code_hosts(&self) -> Option<&CodeHosts> {
        self.code_hosts.as_ref()
    }

    /// The reader of `repository`, whose connection is usable and whose server OneUptime
    /// reaches (`getReachableReader`, after its checks) - or why there is none.
    pub(crate) async fn reader(
        &self,
        project_id: Uuid,
        repository: &Repository,
    ) -> Result<HostReader<'_>, NotRead> {
        let host = if repository.provider() == CodeRepositoryType::GitHub {
            Host::GitHub(self.github_reader(project_id, repository).await?)
        } else {
            let hosts = self.code_hosts.as_ref().ok_or_else(|| {
                not_read("this server has nothing to reach the repository's Git server with")
            })?;
            let api = hosts
                .reader(repository.id)
                .await
                .map_err(not_read)?
                .ok_or_else(|| not_read("the repository's connection is not usable"))?;
            Host::Connection(Box::new(api))
        };
        Ok(HostReader {
            host,
            repository_id: repository.id,
            trees: &self.trees,
        })
    }

    /// The reader of a code tool's `repository` (`getRepositoryReader`), or why there is none.
    async fn code_tool_reader(
        &self,
        project_id: Uuid,
        repository: &CodeToolRepository,
    ) -> Result<HostReader<'_>, String> {
        let read = Repository {
            id: repository.id,
            name: repository.name.clone(),
            repository_hosted_at: Some(repository.hosted_at.as_str().to_string()),
            organization_name: repository.organization_name.clone(),
            repository_name: repository.repository_name.clone(),
            main_branch_name: repository.main_branch_name.clone(),
            repository_url: repository.repository_url.clone(),
            ..Repository::default()
        };
        self.reader(project_id, &read).await.map_err(|why| {
            tracing::debug!(repository = %repository.id, %why, "a repository's code was not read");
            format!(
                "OneUptime cannot read the code of {} right now: it is not connected, or its host's files are not read.",
                repository.full_name()
            )
        })
    }

    /// `readRepositoryTreePaths`: the files on `repository`'s main branch, read once an hour.
    pub async fn code_tree(
        &self,
        project_id: Uuid,
        repository: &CodeToolRepository,
    ) -> Result<Tree, String> {
        let branch = repository.main_branch_name.as_deref().unwrap_or("main");
        let mut reader = self.code_tool_reader(project_id, repository).await?;
        reader.tree(branch).await.map_err(|why| {
            format!(
                "The files of {} were not read: {why}",
                repository.full_name()
            )
        })
    }

    /// `readRepositoryFile`: the file at `path` of `repository` - at `commit_sha` when it is a
    /// commit there that has it, else on `branch` - or none where there is no such file, it is
    /// a folder, or it is binary.
    pub async fn code_file(
        &self,
        project_id: Uuid,
        repository: &CodeToolRepository,
        branch: &str,
        path: &str,
        commit_sha: Option<&str>,
    ) -> Result<Option<CodeFile>, String> {
        let mut reader = self.code_tool_reader(project_id, repository).await?;
        if let Some(sha) = commit_sha {
            match reader.file_content(sha, path).await {
                Ok(Some(file)) => return Ok(Some(CodeFile::new(file, sha))),
                Ok(None) => {}
                Err(why) => {
                    tracing::debug!(%why, "a file was not read at its commit; reading it on its branch");
                }
            }
        }
        let read = reader
            .file_content(branch, path)
            .await
            .map_err(|why| format!("{path} of {} was not read: {why}", repository.full_name()))?;
        Ok(read.map(|file| CodeFile::new(file, branch)))
    }

    /// The code owners file of `repository` on its main branch, with its path: the first its
    /// host looks for. None where there is none. One that could not be read may be that first,
    /// so none after it is taken.
    pub(super) async fn code_owners_file(
        &self,
        project_id: Uuid,
        repository: &CodeToolRepository,
    ) -> Result<Option<(String, CodeOwnersFile)>, String> {
        let branch = repository.main_branch_name.as_deref().unwrap_or("main");
        let mut reader = self.code_tool_reader(project_id, repository).await?;
        for path in code_owners_search_paths(repository.hosted_at) {
            let file = reader.file_content(branch, path).await.map_err(|why| {
                format!("{path} of {} was not read: {why}", repository.full_name())
            })?;
            if let Some(file) = file {
                let owners = parse_code_owners(&file.content);
                return Ok(Some(((*path).to_string(), owners)));
            }
        }
        Ok(None)
    }

    async fn github_reader(
        &self,
        project_id: Uuid,
        repository: &Repository,
    ) -> Result<CodeReader<'_>, NotRead> {
        let app: &GitHubApp = self
            .github_app
            .as_deref()
            .ok_or_else(|| not_read("this server has no GitHub App configured"))?;
        let installation_id = bound_installation_id(&self.db, project_id)
            .await
            .map_err(|error: DbError| not_read(error))?
            .ok_or_else(|| not_read("the project has no GitHub App installation"))?;
        app.code_reader(ConversationRepository {
            installation_id: &installation_id,
            organization_name: repository.organization_name.as_deref().unwrap_or_default(),
            repository_name: repository.repository_name.as_deref().unwrap_or_default(),
        })
        .await
        .map_err(not_read)
    }
}

impl HostReader<'_> {
    /// The repository's branch names that start with `search`, at most `limit`.
    pub(crate) async fn branch_names(
        &mut self,
        search: &str,
        limit: usize,
    ) -> Result<CodeHostBranchNames, NotRead> {
        match &mut self.host {
            Host::GitHub(reader) => reader.branch_names(search, limit).await.map_err(not_read),
            Host::Connection(api) => api.branch_names(search, limit).await.map_err(not_read),
        }
    }

    /// Whether the repository has the branch `name` now.
    pub(crate) async fn has_branch(&mut self, name: &str) -> Result<bool, NotRead> {
        match &mut self.host {
            Host::GitHub(reader) => reader.has_branch(name).await.map_err(not_read),
            Host::Connection(api) => api.has_branch(name).await.map_err(not_read),
        }
    }

    /// The file at `path` on `reference`, a branch or a commit, with its version where the host
    /// says it (`getFileContent`): none when there is no such file, it is a folder, or it is
    /// binary.
    pub(crate) async fn file_content(
        &mut self,
        reference: &str,
        path: &str,
    ) -> Result<Option<CodeHostFileContent>, NotRead> {
        match &mut self.host {
            Host::GitHub(reader) => reader.file_content(reference, path).await.map_err(not_read),
            Host::Connection(api) => api.file_content(reference, path).await.map_err(not_read),
        }
    }

    /// The repository's files at `reference`: a branch, or a commit.
    pub(crate) async fn tree(&mut self, reference: &str) -> Result<Tree, NotRead> {
        let key = (self.repository_id, reference.to_string());
        if let Some(tree) = self.trees.get(&key) {
            return Ok(tree);
        }
        let paths = match &mut self.host {
            Host::GitHub(reader) => reader
                .tree_paths(reference)
                .await
                .map_err(not_read)?
                .ok_or_else(|| not_read(format!("GitHub has no {reference} in it")))?,
            Host::Connection(api) => api.tree_paths(reference).await.map_err(not_read)?,
        };
        let tree = Arc::new(paths);
        self.trees.keep(key, Arc::clone(&tree));
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_list_of_files_makes_room_for_a_new_one() {
        let cache = TreeCache::default();
        let id = Uuid::from_u128(1);
        for number in 0..=MAX_TREES_KEPT {
            cache.keep(
                (id, format!("b{number}")),
                Arc::new(vec![format!("f{number}")]),
            );
        }
        assert!(cache.get(&(id, "b0".to_string())).is_none());
        assert_eq!(
            cache.get(&(id, format!("b{MAX_TREES_KEPT}"))),
            Some(Arc::new(vec![format!("f{MAX_TREES_KEPT}")]))
        );
        assert!(cache.get(&(Uuid::from_u128(2), "b1".to_string())).is_none());
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod coverage_tests;
