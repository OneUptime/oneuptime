//! A repository on GitHub written without a clone, as the OneUptime GitHub App (Node's
//! `CodeHostWriters`' GitHub writer over `GitHubUtil.getDefaultBranchName`, `getBranch`,
//! `createBranch`, `getFileBlobShas` and `commitFilesToBranch`, and `getFileContent`'s version
//! of a file): a branch made from another, whole files written in one commit held to the files
//! as they were read, and the text and version of a file at a ref - with a token that can write
//! that one repository's contents and nothing else.

use std::collections::HashMap;

use base64::Engine;
use serde_json::{json, Value};

use super::conversation::ConversationRepository;
use super::{encode, GitHubApp, GitHubAppError};
use crate::hosts::address::encode_path;
use crate::hosts::types::decode_base64_text;

/// The permissions a repository's contents are written with.
pub const CODE_WRITE_PERMISSIONS: &[(&str, &str)] = &[("contents", "write"), ("metadata", "read")];

/// A branch, as GitHub has it (`GitHubBranchInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubBranch {
    pub name: String,
    pub head_sha: String,
    pub is_protected: bool,
}

/// What a commit would find at a path (`GitHubFileBlob`): the version of the file there, none
/// where there is no file, or why it could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileBlob {
    Found {
        file_path: String,
        blob_sha: Option<String>,
    },
    Unreadable {
        file_path: String,
        failure: String,
    },
}

/// A file and its version at a ref (`CodeHostFileContent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    pub content: String,
    pub blob_sha: Option<String>,
}

/// A file written whole (`CodeHostFileWrite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileWrite {
    pub file_path: String,
    pub content: String,
}

/// A file a commit is held to: as it was read (`CodeHostFileExpected`) - none where there was
/// no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileExpected {
    pub file_path: String,
    pub blob_sha: Option<String>,
}

/// The commit made (`GitHubCommitResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMade {
    pub commit_sha: String,
    pub branch_name: String,
    pub html_url: String,
}

/// A repository's writer: the App, with a token for its contents.
pub struct CodeWriter<'a> {
    app: &'a GitHubApp,
    token: String,
    repository_url: String,
    organization_name: String,
    repository_name: String,
}

/// The token is a credential: only the repository is printed.
impl std::fmt::Debug for CodeWriter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeWriter")
            .field("organization_name", &self.organization_name)
            .field("repository_name", &self.repository_name)
            .finish_non_exhaustive()
    }
}

/// What the commit's files were refused for (`CodeHostFilesMovedError`): changed on the
/// branch after they were read.
pub const FILES_MOVED_MESSAGE: &str = "The files changed after they were read";

impl GitHubApp {
    /// A writer of `repository`'s contents.
    pub async fn code_writer<'a>(
        &'a self,
        repository: ConversationRepository<'_>,
    ) -> Result<CodeWriter<'a>, GitHubAppError> {
        let (owner, name) = (repository.organization_name, repository.repository_name);
        let token = self
            .repository_token(
                repository.installation_id,
                owner,
                name,
                CODE_WRITE_PERMISSIONS,
            )
            .await?;
        Ok(CodeWriter {
            app: self,
            token,
            repository_url: format!("{}/repos/{}/{}", self.api_base, encode(owner), encode(name)),
            organization_name: owner.to_string(),
            repository_name: name.to_string(),
        })
    }
}

impl CodeWriter<'_> {
    fn full_name(&self) -> String {
        format!("{}/{}", self.organization_name, self.repository_name)
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        what: &str,
    ) -> Result<super::Answer, GitHubAppError> {
        let doing = format!("OneUptime asked GitHub {what} of {}, and", self.full_name());
        let mut request = self
            .app
            .http()?
            .request(method, format!("{}{path}", self.repository_url))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        self.app.send(request, &doing).await
    }

    fn refused(&self, what: &str, answer: &super::Answer) -> GitHubAppError {
        GitHubAppError::Failed(format!(
            "GitHub refused {what} of {}. {}",
            self.full_name(),
            answer.describe()
        ))
    }

    /// The branch GitHub itself says is the default (`getDefaultBranchName`).
    pub async fn default_branch_name(&self) -> Result<String, GitHubAppError> {
        let answer = self
            .call(reqwest::Method::GET, "", None, "for the default branch")
            .await?;
        if !answer.is_success() {
            return Err(self.refused("the default branch", &answer));
        }
        Ok(answer
            .body
            .get("default_branch")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// A branch's head and protection, or none when it is not there (`getBranch`).
    pub async fn branch(&self, branch_name: &str) -> Result<Option<GitHubBranch>, GitHubAppError> {
        let answer = self
            .call(
                reqwest::Method::GET,
                &format!("/branches/{}", encode(branch_name)),
                None,
                "for a branch",
            )
            .await?;
        if answer.status == 404 {
            return Ok(None);
        }
        if !answer.is_success() {
            return Err(self.refused("a branch", &answer));
        }
        Ok(Some(GitHubBranch {
            name: answer
                .body
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(branch_name)
                .to_string(),
            head_sha: answer
                .body
                .get("commit")
                .and_then(|commit| commit.get("sha"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            is_protected: answer.body.get("protected") == Some(&Value::Bool(true)),
        }))
    }

    /// A branch made at another's head (`createBranch`): false when one of its name is there
    /// (GitHub answers 422), so a caller picks another name.
    pub async fn create_branch(
        &self,
        branch_name: &str,
        from_branch_name: &str,
    ) -> Result<bool, GitHubAppError> {
        let Some(source) = self.branch(from_branch_name).await? else {
            return Err(GitHubAppError::Failed(format!(
                "Cannot branch from \"{from_branch_name}\" — no such branch in {}.",
                self.full_name()
            )));
        };
        let answer = self
            .call(
                reqwest::Method::POST,
                "/git/refs",
                Some(json!({ "ref": format!("refs/heads/{branch_name}"), "sha": source.head_sha })),
                "to make a branch",
            )
            .await?;
        if answer.status == 422 {
            return Ok(false);
        }
        if !answer.is_success() {
            return Err(self.refused("the branch", &answer));
        }
        Ok(true)
    }

    /// The file at `file_path` on `reference`, with its version (`getFileContent`): none when
    /// there is no file there, it is a folder, or binary.
    pub async fn file_content(
        &self,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<FileContent>, GitHubAppError> {
        let answer = self
            .call(
                reqwest::Method::GET,
                &format!(
                    "/contents/{}?ref={}",
                    encode_path(file_path),
                    encode(reference)
                ),
                None,
                "for a file",
            )
            .await?;
        if answer.status == 404 {
            return Ok(None);
        }
        if !answer.is_success() {
            return Err(self.refused("a file", &answer));
        }
        let file = &answer.body;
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
        Ok(decode_base64_text(encoded).map(|content| FileContent {
            content,
            blob_sha: file
                .get("sha")
                .and_then(Value::as_str)
                .filter(|sha| !sha.is_empty())
                .map(str::to_string),
        }))
    }

    /// What is at each path on `branch_name` as a commit there would find it
    /// (`getFileBlobShas`): one answer per path, in their order.
    pub async fn file_blob_shas(&self, branch_name: &str, file_paths: &[String]) -> Vec<FileBlob> {
        let mut blobs = Vec::with_capacity(file_paths.len());
        for file_path in file_paths {
            let answer = self
                .call(
                    reqwest::Method::GET,
                    &format!(
                        "/contents/{}?ref={}",
                        encode_path(file_path),
                        encode(branch_name)
                    ),
                    None,
                    "for a file's version",
                )
                .await;
            blobs.push(match answer {
                Err(_) => FileBlob::Unreadable {
                    file_path: file_path.clone(),
                    failure: "GitHub could not be reached.".to_string(),
                },
                Ok(answer) if answer.status == 404 => FileBlob::Found {
                    file_path: file_path.clone(),
                    blob_sha: None,
                },
                Ok(answer) if !answer.is_success() => FileBlob::Unreadable {
                    file_path: file_path.clone(),
                    failure: format!("GitHub answered {} for it.", answer.status),
                },
                Ok(answer) if answer.body.is_array() => FileBlob::Unreadable {
                    file_path: file_path.clone(),
                    failure: "It is a folder on GitHub.".to_string(),
                },
                Ok(answer) => match answer
                    .body
                    .get("sha")
                    .and_then(Value::as_str)
                    .filter(|sha| !sha.is_empty())
                {
                    Some(sha) => FileBlob::Found {
                        file_path: file_path.clone(),
                        blob_sha: Some(sha.to_string()),
                    },
                    None => FileBlob::Unreadable {
                        file_path: file_path.clone(),
                        failure: "GitHub did not say which version it is.".to_string(),
                    },
                },
            });
        }
        blobs
    }

    /// One commit on `branch_name` writing each file whole, held to `expected`
    /// (`commitFilesToBranch`): built on the branch head's tree, so files not named are kept,
    /// and refused before anything is written when a file it is held to is no longer as it was
    /// read. The branch moves only as a fast-forward; one that moved meanwhile is tried once
    /// more on its new head, then refused.
    pub async fn commit_files(
        &self,
        branch_name: &str,
        commit_message: &str,
        files: &[FileWrite],
        expected: &[FileExpected],
    ) -> Result<CommitMade, GitHubAppError> {
        if files.is_empty() {
            return Err(GitHubAppError::Failed(
                "No file changes were provided to commit.".to_string(),
            ));
        }
        let mut blob_shas: HashMap<String, String> = HashMap::new();
        for attempt in 1.. {
            match self
                .commit_on_head(branch_name, commit_message, files, expected, &mut blob_shas)
                .await?
            {
                Some(made) => return Ok(made),
                None if expected.is_empty() || attempt >= 2 => {
                    return Err(GitHubAppError::Failed(format!(
                        "{FILES_MOVED_MESSAGE}: GitHub did not move the branch: it changed while the commit was being made."
                    )))
                }
                None => {}
            }
        }
        Err(GitHubAppError::Failed(FILES_MOVED_MESSAGE.to_string()))
    }

    /// One commit on the branch's head as it is now, and the branch moved to it as a
    /// fast-forward (`commitOnBranchHead`): none when the branch moved meanwhile.
    async fn commit_on_head(
        &self,
        branch_name: &str,
        commit_message: &str,
        files: &[FileWrite],
        expected: &[FileExpected],
        blob_shas: &mut HashMap<String, String>,
    ) -> Result<Option<CommitMade>, GitHubAppError> {
        // 1. Where the branch points.
        let reference = self
            .call(
                reqwest::Method::GET,
                &format!("/git/ref/heads/{}", encode(branch_name)),
                None,
                "for a branch's head",
            )
            .await?;
        if !reference.is_success() {
            return Err(self.refused("the branch's head", &reference));
        }
        let base_commit_sha = reference
            .body
            .get("object")
            .and_then(|object| object.get("sha"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // 2. That commit's tree, so the files not named carry over.
        let base_commit = self
            .call(
                reqwest::Method::GET,
                &format!("/git/commits/{}", encode(&base_commit_sha)),
                None,
                "for a commit",
            )
            .await?;
        if !base_commit.is_success() {
            return Err(self.refused("the commit", &base_commit));
        }
        let base_tree_sha = base_commit
            .body
            .get("tree")
            .and_then(|tree| tree.get("sha"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // 3. Every path's mode and version on that tree (`getTreeEntries`).
        let tree = self
            .call(
                reqwest::Method::GET,
                &format!("/git/trees/{}?recursive=1", encode(&base_tree_sha)),
                None,
                "for a tree",
            )
            .await?;
        if !tree.is_success() {
            return Err(self.refused("the tree", &tree));
        }
        let is_truncated = tree.body.get("truncated") == Some(&Value::Bool(true));
        let entries: HashMap<String, (String, String, String)> = tree
            .body
            .get("tree")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
                Some((
                    text("path")?,
                    (
                        text("mode").unwrap_or_default(),
                        text("type").unwrap_or_default(),
                        text("sha").unwrap_or_default(),
                    ),
                ))
            })
            .collect();
        // Each file it is held to, as this head has it: one not as it was read is refused.
        let mut moved: Vec<String> = Vec::new();
        for held in expected {
            let is_written = files.iter().any(|file| file.file_path == held.file_path);
            let entry = entries.get(&held.file_path);
            if !is_written || (entry.is_none() && is_truncated) {
                continue;
            }
            let there = entry
                .filter(|(_, kind, _)| kind == "blob")
                .map(|(_, _, sha)| sha.clone());
            if there != held.blob_sha {
                moved.push(held.file_path.clone());
            }
        }
        if !moved.is_empty() {
            return Err(GitHubAppError::Failed(format!(
                "{FILES_MOVED_MESSAGE}: GitHub has a file the commit writes otherwise than it was read ({}).",
                moved.join(", ")
            )));
        }
        // 4. A blob per file, carrying its path's mode forward.
        let mut tree_entries: Vec<Value> = Vec::with_capacity(files.len());
        for file in files {
            let blob_sha = match blob_shas.get(&file.file_path) {
                Some(sha) => sha.clone(),
                None => {
                    let blob = self
                        .call(
                            reqwest::Method::POST,
                            "/git/blobs",
                            Some(json!({
                                "content": base64::engine::general_purpose::STANDARD
                                    .encode(file.content.as_bytes()),
                                "encoding": "base64",
                            })),
                            "to keep a file",
                        )
                        .await?;
                    if !blob.is_success() {
                        return Err(self.refused("the file", &blob));
                    }
                    let sha = blob
                        .body
                        .get("sha")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    blob_shas.insert(file.file_path.clone(), sha.clone());
                    sha
                }
            };
            let mode = entries
                .get(&file.file_path)
                .map(|(mode, _, _)| mode.as_str())
                .filter(|mode| !mode.is_empty());
            // A symlink or a submodule is no text file to write over.
            if let Some(kind @ ("120000" | "160000")) = mode {
                return Err(GitHubAppError::Failed(format!(
                    "\"{}\" is a {}, which cannot be rewritten as a text file.",
                    file.file_path,
                    if kind == "120000" {
                        "symlink"
                    } else {
                        "submodule"
                    }
                )));
            }
            tree_entries.push(json!({
                "path": file.file_path,
                "mode": mode.unwrap_or("100644"),
                "type": "blob",
                "sha": blob_sha,
            }));
        }
        // 5. A tree of those blobs over the base tree.
        let new_tree = self
            .call(
                reqwest::Method::POST,
                "/git/trees",
                Some(json!({ "base_tree": base_tree_sha, "tree": tree_entries })),
                "to make a tree",
            )
            .await?;
        if !new_tree.is_success() {
            return Err(self.refused("the tree", &new_tree));
        }
        // 6. The commit.
        let commit = self
            .call(
                reqwest::Method::POST,
                "/git/commits",
                Some(json!({
                    "message": commit_message,
                    "tree": new_tree.body.get("sha").and_then(Value::as_str).unwrap_or_default(),
                    "parents": [base_commit_sha],
                })),
                "to make a commit",
            )
            .await?;
        if !commit.is_success() {
            return Err(self.refused("the commit", &commit));
        }
        let commit_sha = commit
            .body
            .get("sha")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // 7. The branch moved, never forced: a push meanwhile refuses it.
        let moved = self
            .call(
                reqwest::Method::PATCH,
                &format!("/git/refs/heads/{}", encode(branch_name)),
                Some(json!({ "sha": commit_sha, "force": false })),
                "to move a branch",
            )
            .await?;
        if !moved.is_success() {
            if moved.status == 422 && moved.describe().to_lowercase().contains("fast forward") {
                return Ok(None);
            }
            return Err(self.refused("moving the branch", &moved));
        }
        Ok(Some(CommitMade {
            html_url: format!(
                "https://github.com/{}/{}/commit/{commit_sha}",
                self.organization_name, self.repository_name
            ),
            commit_sha,
            branch_name: branch_name.to_string(),
        }))
    }
}
