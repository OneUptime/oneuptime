//! A repository's code on GitHub, read as the OneUptime GitHub App (Node's
//! `GitHubUtil.listBranchNames`, `getFileContent` and `getRepositoryTreePaths`): its branches'
//! names, a file with its version and the files there are, with a token that can read that one
//! repository's contents and nothing else.

use serde_json::Value;

use super::conversation::ConversationRepository;
use super::{encode, GitHubApp, GitHubAppError};
use crate::hosts::address::encode_path;
use crate::hosts::types::{
    decode_base64_text, read_blob_paths, CodeHostBranchNames, MAX_BRANCH_NAMES,
};
use crate::hosts::writes::CodeHostFileContent;

/// The permissions a repository's code is read with.
pub const CODE_READ_PERMISSIONS: &[(&str, &str)] = &[("contents", "read"), ("metadata", "read")];

/// What a git ref of a branch starts with.
const BRANCH_REF_PREFIX: &str = "refs/heads/";

/// A repository's reader: the App, with a token for its contents.
pub struct CodeReader<'a> {
    app: &'a GitHubApp,
    token: String,
    repository_url: String,
    repository_name: String,
}

/// The token is a credential: only the repository is printed.
impl std::fmt::Debug for CodeReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeReader")
            .field("repository", &self.repository_name)
            .finish_non_exhaustive()
    }
}

impl GitHubApp {
    /// A reader of `repository`'s code.
    pub async fn code_reader<'a>(
        &'a self,
        repository: ConversationRepository<'_>,
    ) -> Result<CodeReader<'a>, GitHubAppError> {
        let (owner, name) = (repository.organization_name, repository.repository_name);
        let token = self
            .repository_token(
                repository.installation_id,
                owner,
                name,
                CODE_READ_PERMISSIONS,
            )
            .await?;
        Ok(CodeReader {
            app: self,
            token,
            repository_url: format!("{}/repos/{}/{}", self.api_base, encode(owner), encode(name)),
            repository_name: format!("{owner}/{name}"),
        })
    }
}

/// The names a list GitHub answered holds, once each and in its order (`readNames`).
fn read_names(entries: &Value, read: impl Fn(&Value) -> Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in entries.as_array().into_iter().flatten().filter_map(read) {
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    names
}

impl CodeReader<'_> {
    /// What GitHub answered for `path` of the repository, or none where nothing is (404).
    async fn get(&self, path: &str, what: &str) -> Result<Option<Value>, GitHubAppError> {
        let doing = format!(
            "OneUptime asked GitHub for {what} of {}, and",
            self.repository_name
        );
        let answer = self
            .app
            .send(
                self.app
                    .http()?
                    .get(format!("{}{path}", self.repository_url))
                    .bearer_auth(&self.token),
                &doing,
            )
            .await?;
        if answer.status == 404 {
            return Ok(None);
        }
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer {what} of {}. {}",
                self.repository_name,
                answer.describe()
            )));
        }
        Ok(Some(answer.body))
    }

    /// The repository's branch names (`listBranchNames`): the first page GitHub lists, or -
    /// given what a person typed - those whose names start with it.
    pub async fn branch_names(
        &self,
        search: &str,
        limit: usize,
    ) -> Result<CodeHostBranchNames, GitHubAppError> {
        let search = search.trim();
        let limit = limit.clamp(1, MAX_BRANCH_NAMES);
        if search.is_empty() {
            let Some(answer) = self
                .get(&format!("/branches?per_page={limit}"), "the branches")
                .await?
            else {
                return Err(GitHubAppError::Failed(format!(
                    "GitHub has no repository {} the OneUptime GitHub App can read.",
                    self.repository_name
                )));
            };
            let names = read_names(&answer, |entry| entry.get("name").and_then(Value::as_str));
            return Ok(CodeHostBranchNames {
                is_complete: names.len() < limit,
                names,
            });
        }
        // A prefix nothing starts with reads as an empty list on GitHub; a 404 too.
        let refs = self
            .get(
                &format!("/git/matching-refs/heads/{}", encode_path(search)),
                "the branches",
            )
            .await?
            .unwrap_or(Value::Null);
        let mut names = read_names(&refs, |entry| {
            entry
                .get("ref")
                .and_then(Value::as_str)
                .and_then(|name| name.strip_prefix(BRANCH_REF_PREFIX))
        });
        let is_complete = names.len() <= limit;
        names.truncate(limit);
        Ok(CodeHostBranchNames { names, is_complete })
    }

    /// Whether the repository has the branch `name` now (`getBranch`).
    pub async fn has_branch(&self, name: &str) -> Result<bool, GitHubAppError> {
        let found = self
            .get(&format!("/branches/{}", encode(name)), "the branch")
            .await?;
        Ok(found.is_some())
    }

    /// Every file in the repository at `reference`, by its path (`getRepositoryTreePaths`);
    /// none when GitHub knows no such branch or commit. A very large repository's list is cut
    /// by GitHub.
    pub async fn tree_paths(&self, reference: &str) -> Result<Option<Vec<String>>, GitHubAppError> {
        let path = format!("/git/trees/{}?recursive=1", encode(reference));
        let Some(answer) = self.get(&path, "the files").await? else {
            return Ok(None);
        };
        if answer.get("truncated") == Some(&Value::Bool(true)) {
            tracing::warn!(
                "GitHub's list of the files of {} is cut: the repository is very large, so a file may not be found in it.",
                self.repository_name
            );
        }
        let tree = answer.get("tree").and_then(Value::as_array);
        Ok(Some(
            read_blob_paths(tree.map(Vec::as_slice).unwrap_or_default()).collect(),
        ))
    }

    /// The file at `file_path` on `reference`, with its version (`getFileContent`): none when
    /// there is no such file, it is a folder, or it is binary. One GitHub does not hand over
    /// whole is refused, saying so.
    pub async fn file_content(
        &self,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<CodeHostFileContent>, GitHubAppError> {
        let Some(file) = self
            .get(
                &format!(
                    "/contents/{}?ref={}",
                    encode_path(file_path),
                    encode(reference)
                ),
                file_path,
            )
            .await?
        else {
            return Ok(None);
        };
        read_file_content(&file, file_path)
    }
}

/// The file that GitHub's contents API answered with: its text and its git blob.
pub(super) fn read_file_content(
    file: &Value,
    file_path: &str,
) -> Result<Option<CodeHostFileContent>, GitHubAppError> {
    // A folder answers the list of its entries.
    if file.get("type").and_then(Value::as_str) != Some("file") {
        return Ok(None);
    }
    let encoding = file.get("encoding").and_then(Value::as_str).unwrap_or("");
    if !matches!(encoding, "" | "base64") {
        return Err(GitHubAppError::Failed(format!(
            "{file_path} is more than GitHub hands over at once."
        )));
    }
    let encoded = file.get("content").and_then(Value::as_str).unwrap_or("");
    Ok(
        decode_base64_text(encoded).map(|content| CodeHostFileContent {
            content,
            blob_sha: file
                .get("sha")
                .and_then(Value::as_str)
                .filter(|sha| !sha.is_empty())
                .map(str::to_string),
        }),
    )
}
