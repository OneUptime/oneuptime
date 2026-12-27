//! A Git repository on Azure DevOps, read through its file API (Node's `AzureDevOpsApi`).
//!
//! A repository connected as a Git repository - the address it is cloned by, a username, and a
//! password or personal access token - is pushed to by a Runner and read for its branches with
//! Git's own protocol ([`super::smart_http`]). A Git server OneUptime does not know has nothing
//! else to read. Azure DevOps has: Azure DevOps Services (dev.azure.com and its older
//! `<organization>.visualstudio.com`) and Azure DevOps Server (TFS) both serve a Git REST API
//! beside each repository, and take the credentials Git signs in with - HTTP Basic, the username
//! and the token. So there OneUptime reads the repository's tree as it does on GitLab: for the
//! files a stack trace or a profile runs through.
//!
//! - The address is read by [`read_azure_devops_repository`]: the API is where the
//!   repository's `_git` is, under its collection and its project.
//! - api-version 5.0, Azure DevOps Server 2019's: every later Server and Azure DevOps Services
//!   take it too.
//! - Every request goes through the transport every client of a Git server a person named does
//!   and the rules [`CodeHostApiClient`] keeps.
//! - Azure DevOps lists a tree in one answer: Items - List has no pages. A tree too large for
//!   one answer is read a folder at a time instead - each folder whole where it fits, one level
//!   of it where it does not.
//! - One file's text is read as its item, with its contents ([`AzureDevOpsApi::file_text`]).
//! - Nothing it returns carries the token, nor its Basic header.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use base64::Engine;
use serde_json::Value;

use super::address::{read_azure_devops_repository, AzureDevOpsRepositoryAddress};
use super::api::{CodeHostApiAnswer, CodeHostApiClient, CodeHostQuery};
use super::http::{CodeHostHttpError, CodeHostHttpErrorKind, CodeHostTransport};
use super::types::read_string;

/// The REST API version asked for (`AZURE_DEVOPS_API_VERSION`): Azure DevOps Server 2019's.
pub const AZURE_DEVOPS_API_VERSION: &str = "5.0";

/// What the token needs, said when Azure DevOps refuses it a read
/// (`AZURE_DEVOPS_TOKEN_SCOPE_HINT`).
pub const AZURE_DEVOPS_TOKEN_SCOPE_HINT: &str = "A personal access token needs the Code (Read & write) scope: OneUptime reads the files with it, and AI pushes its branch.";

/// At most this many paths of a tree are read (`AZURE_DEVOPS_MAX_TREE_PATHS`): as many as
/// Forgejo's are.
pub const AZURE_DEVOPS_MAX_TREE_PATHS: usize = 100_000;

/// At most this many listings make up one tree (`AZURE_DEVOPS_MAX_TREE_LISTINGS`): one for
/// most, more for a tree too large for one answer. A tree past them is cut there.
pub const AZURE_DEVOPS_MAX_TREE_LISTINGS: usize = 100;

/// How far a listing reaches below its folder (`VersionControlRecursionType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recursion {
    /// The folder and everything under it.
    Full,
    /// The folder and what is directly in it.
    OneLevel,
}

impl Recursion {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::OneLevel => "OneLevel",
        }
    }
}

/// One entry of a listing (`GitItem`), as read here.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    /// Its path as Azure DevOps writes it, and a listing of it is scoped by: `/src`.
    scope_path: String,
    /// Its path in the repository: `src/app.ts` (`""` for the root).
    path: String,
    /// A file: a blob. A submodule (a commit) is neither a file nor a folder.
    is_file: bool,
    /// A folder: a tree.
    is_folder: bool,
}

impl Item {
    /// One entry of a listing, or none for one that is not an item (`readItem`).
    fn read(raw: &Value) -> Option<Self> {
        let entry = raw.as_object()?;
        let scope_path = read_string(entry.get("path"));
        if !scope_path.starts_with('/') {
            return None;
        }
        let kind = read_string(entry.get("gitObjectType")).to_lowercase();
        let is_folder = kind == "tree"
            || (kind.is_empty() && entry.get("isFolder").and_then(Value::as_bool) == Some(true));
        Some(Self {
            path: repository_path(&scope_path).to_string(),
            is_file: kind == "blob" || (kind.is_empty() && !is_folder),
            is_folder,
            scope_path,
        })
    }
}

/// A path in the repository, as every other host writes it: no leading slash
/// (`toRepositoryPath`).
fn repository_path(path: &str) -> &str {
    path.trim_start_matches('/')
}

/// Whether an item's path is below a folder's - never the folder itself (`isInside`).
fn is_inside(path: &str, folder: &str) -> bool {
    if folder == "/" {
        return path.len() > 1;
    }
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn is_too_large(error: &CodeHostHttpError) -> bool {
    error.kind == CodeHostHttpErrorKind::TooLarge
}

/// A Git repository on Azure DevOps, as one username and token read it (`AzureDevOpsApi`).
#[derive(Debug, Clone)]
pub struct AzureDevOpsApi {
    client: CodeHostApiClient,
    repository: AzureDevOpsRepositoryAddress,
}

impl AzureDevOpsApi {
    /// The repository at `repository`, read with `username` and `password` (what Git signs in
    /// with: any name, with a personal access token) through `transport`.
    pub fn new(
        repository: AzureDevOpsRepositoryAddress,
        username: &str,
        password: &str,
        transport: Arc<dyn CodeHostTransport>,
    ) -> Self {
        let basic =
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        let provider_name = if repository.is_services {
            "Azure DevOps"
        } else {
            "Azure DevOps Server"
        };
        Self {
            client: CodeHostApiClient::new(
                provider_name,
                repository.api_url.clone(),
                vec![("Authorization".to_string(), format!("Basic {basic}"))],
                // The token, and the header it is in: either would sign in.
                vec![password.to_string(), basic],
                transport,
            )
            .with_scope_hint(AZURE_DEVOPS_TOKEN_SCOPE_HINT),
            repository,
        }
    }

    /// The reader of a Git repository by the address it is cloned by, or none where that is not
    /// a repository's address on Azure DevOps (`forCloneUrl`).
    pub fn for_clone_url(
        clone_url: &str,
        username: &str,
        password: &str,
        transport: Arc<dyn CodeHostTransport>,
    ) -> Option<Self> {
        read_azure_devops_repository(clone_url)
            .map(|repository| Self::new(repository, username, password, transport))
    }

    /// Waits between retries as `back_off` says: a test's seam.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_back_off(mut self, back_off: super::api::BackOff) -> Self {
        self.client = self.client.with_back_off(back_off);
        self
    }

    /// Where the repository is.
    pub fn repository(&self) -> &AzureDevOpsRepositoryAddress {
        &self.repository
    }

    /// Every file path in the repository's tree at `reference`, a branch - or a commit, when
    /// `is_commit_sha` (`getTreePaths`). One listing holds the whole tree where it fits in one
    /// answer. A tree too large for one is read a folder at a time: each folder whole where it
    /// fits, and where it does not, one level of it - its own files, and its folders, read the
    /// same way after. A tree past [`AZURE_DEVOPS_MAX_TREE_LISTINGS`] listings or
    /// [`AZURE_DEVOPS_MAX_TREE_PATHS`] paths is cut there.
    pub async fn tree_paths(
        &self,
        reference: &str,
        is_commit_sha: bool,
    ) -> Result<Vec<String>, CodeHostHttpError> {
        let mut paths: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut folders: VecDeque<String> = VecDeque::from(["/".to_string()]);
        let mut queued: HashSet<String> = HashSet::from(["/".to_string()]);
        let mut listings = 0usize;
        while paths.len() < AZURE_DEVOPS_MAX_TREE_PATHS && listings < AZURE_DEVOPS_MAX_TREE_LISTINGS
        {
            let Some(folder) = folders.pop_front() else {
                break;
            };
            listings += 1;
            let items = match self
                .list_items(&folder, reference, Recursion::Full, is_commit_sha)
                .await
            {
                Ok(items) => items,
                Err(error) if !is_too_large(&error) => return Err(error),
                Err(_) => {
                    if listings >= AZURE_DEVOPS_MAX_TREE_LISTINGS {
                        break;
                    }
                    listings += 1;
                    let items = match self
                        .list_items(&folder, reference, Recursion::OneLevel, is_commit_sha)
                        .await
                    {
                        Ok(items) => items,
                        // A folder with more directly in it than one answer holds: the root's
                        // means no tree at all; another's is left out, and the rest of the
                        // tree is still read.
                        Err(error) if folder != "/" && is_too_large(&error) => continue,
                        Err(error) => return Err(error),
                    };
                    for item in &items {
                        if item.is_folder
                            && is_inside(&item.scope_path, &folder)
                            && queued.insert(item.scope_path.clone())
                        {
                            folders.push_back(item.scope_path.clone());
                        }
                    }
                    items
                }
            };
            for item in items {
                if paths.len() >= AZURE_DEVOPS_MAX_TREE_PATHS {
                    break;
                }
                if item.is_file && !item.path.is_empty() && seen.insert(item.path.clone()) {
                    paths.push(item.path);
                }
            }
        }
        Ok(paths)
    }

    /// The text of the file at `file_path` at `reference`, a branch - or a commit, when
    /// `is_commit_sha` (`getFileContent`). None for an empty path, which names no file and is
    /// not asked for; for a file or a branch Azure DevOps cannot find (it answers 404 to both);
    /// for a folder or a submodule; and for a binary file, as Azure DevOps marks one or by the
    /// NUL in it. An answer without the contents is an error, never an empty file.
    pub async fn file_text(
        &self,
        reference: &str,
        is_commit_sha: bool,
        file_path: &str,
    ) -> Result<Option<String>, CodeHostHttpError> {
        let path = repository_path(file_path);
        if path.is_empty() {
            return Ok(None);
        }
        let answer = match self
            .items(vec![
                ("path", Some(format!("/{path}").into())),
                ("includeContent", Some(true.into())),
                ("includeContentMetadata", Some(true.into())),
                ("versionDescriptor.version", Some(reference.into())),
                (
                    "versionDescriptor.versionType",
                    Some(if is_commit_sha { "commit" } else { "branch" }.into()),
                ),
            ])
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(Value::Object(item)) = &answer.json else {
            return Err(self.bad_answer("the file"));
        };
        let kind = read_string(item.get("gitObjectType")).to_lowercase();
        if item.get("isFolder").and_then(Value::as_bool) == Some(true)
            || (!kind.is_empty() && kind != "blob")
        {
            return Ok(None);
        }
        let marked_binary = item
            .get("contentMetadata")
            .and_then(|metadata| metadata.get("isBinary"))
            .and_then(Value::as_bool)
            == Some(true);
        if marked_binary {
            return Ok(None);
        }
        let Some(content) = item.get("content").and_then(Value::as_str) else {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::BadResponse,
                format!(
                    "{} answered for {path} without its contents.",
                    self.client.provider_name()
                ),
            ));
        };
        // A binary file Azure DevOps did not mark as one: nothing a reader can use.
        if content.contains('\0') {
            return Ok(None);
        }
        Ok(Some(content.to_string()))
    }

    /// One listing of a folder at a branch or commit, as far down as `recursion` says
    /// (`listItems`).
    async fn list_items(
        &self,
        scope_path: &str,
        reference: &str,
        recursion: Recursion,
        is_commit_sha: bool,
    ) -> Result<Vec<Item>, CodeHostHttpError> {
        let answer = self
            .items(vec![
                ("scopePath", Some(scope_path.into())),
                ("recursionLevel", Some(recursion.as_str().into())),
                ("versionDescriptor.version", Some(reference.into())),
                (
                    "versionDescriptor.versionType",
                    Some(if is_commit_sha { "commit" } else { "branch" }.into()),
                ),
            ])
            .await?;
        let entries = match &answer.json {
            Some(Value::Array(entries)) => entries,
            Some(Value::Object(body)) => match body.get("value") {
                Some(Value::Array(entries)) => entries,
                _ => return Err(self.bad_answer("the tree")),
            },
            _ => return Err(self.bad_answer("the tree")),
        };
        Ok(entries.iter().filter_map(Item::read).collect())
    }

    /// One request to Items, in api-version 5.0 (`getItems`). Azure DevOps Services answers
    /// credentials it did not take with its sign-in page (203 and HTML), which is said as the
    /// refusal it is.
    async fn items(
        &self,
        mut query: CodeHostQuery,
    ) -> Result<CodeHostApiAnswer, CodeHostHttpError> {
        query.push(("api-version", Some(AZURE_DEVOPS_API_VERSION.into())));
        match self.client.get_json("/items", query).await {
            Err(error)
                if error.kind == CodeHostHttpErrorKind::BadResponse && error.status == Some(203) =>
            {
                Err(CodeHostHttpError::new(
                    CodeHostHttpErrorKind::Unauthorized,
                    format!(
                        "{} answered with its sign-in page: it did not take the username and password or access token. Check them, and that the token has not expired.",
                        self.client.provider_name()
                    ),
                )
                .with_status(203))
            }
            answered => answered,
        }
    }

    fn bad_answer(&self, what: &str) -> CodeHostHttpError {
        CodeHostHttpError::new(
            CodeHostHttpErrorKind::BadResponse,
            format!(
                "The server did not say {what} as {}'s API does. Check the repository's address.",
                self.client.provider_name()
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::http::{CodeHostHttpRequest, CodeHostHttpResponse};
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::time::Duration;

    const REPOSITORY: &str = "https://dev.azure.com/acme/Shop/_git/checkout";
    const ITEMS: &str = "https://dev.azure.com/acme/Shop/_apis/git/repositories/checkout/items";

    /// Azure DevOps' Items, answering each listing by its folder and recursion: `answers`
    /// gives a folder's entries, or none for an answer too large for OneUptime to read.
    struct FakeItems {
        answers: fn(&str, &str) -> Result<serde_json::Value, CodeHostHttpErrorKind>,
        asked: Mutex<Vec<CodeHostHttpRequest>>,
    }

    /// What it was asked carries the token: nothing of it is printed.
    impl std::fmt::Debug for FakeItems {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("FakeItems")
        }
    }

    #[async_trait::async_trait]
    impl CodeHostTransport for FakeItems {
        async fn send(
            &self,
            request: CodeHostHttpRequest,
        ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
            if let Ok(mut asked) = self.asked.lock() {
                asked.push(request.clone());
            }
            let url = reqwest::Url::parse(&request.url)
                .map_err(|_| CodeHostHttpError::new(CodeHostHttpErrorKind::NotAllowed, "no"))?;
            let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
            let folder = query.get("scopePath").cloned().unwrap_or_default();
            let recursion = query.get("recursionLevel").cloned().unwrap_or_default();
            match (self.answers)(&folder, &recursion) {
                Ok(body) => Ok(CodeHostHttpResponse::new(
                    200,
                    body.to_string(),
                    BTreeMap::new(),
                )),
                Err(kind) => Err(CodeHostHttpError::new(kind, "too large")),
            }
        }
    }

    fn api(
        answers: fn(&str, &str) -> Result<serde_json::Value, CodeHostHttpErrorKind>,
    ) -> (Arc<FakeItems>, Option<AzureDevOpsApi>) {
        let transport = Arc::new(FakeItems {
            answers,
            asked: Mutex::default(),
        });
        let api = AzureDevOpsApi::for_clone_url(REPOSITORY, "ada", "pat-secret", transport.clone())
            .map(|api| api.with_back_off(|_| Duration::ZERO));
        (transport, api)
    }

    fn entries(paths: &[(&str, &str)]) -> serde_json::Value {
        let value: Vec<serde_json::Value> = paths
            .iter()
            .map(|(path, kind)| serde_json::json!({ "path": path, "gitObjectType": kind }))
            .collect();
        serde_json::json!({ "count": value.len(), "value": value })
    }

    #[tokio::test]
    async fn a_tree_that_fits_one_answer_is_read_in_one_listing() -> Result<(), CodeHostHttpError> {
        let (transport, api) = api(|_, _| {
            Ok(entries(&[
                ("/", "tree"),
                ("/README.md", "blob"),
                ("/src", "tree"),
                ("/src/app.ts", "blob"),
                ("/vendor/lib", "commit"),
            ]))
        });
        let api =
            api.ok_or_else(|| CodeHostHttpError::new(CodeHostHttpErrorKind::NotAllowed, "no api"))?;
        assert_eq!(
            api.tree_paths("release/1", false).await?,
            vec!["README.md".to_string(), "src/app.ts".to_string()]
        );
        let asked = transport
            .asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default();
        assert_eq!(asked.len(), 1);
        assert_eq!(
            asked[0].url,
            format!("{ITEMS}?scopePath=%2F&recursionLevel=Full&versionDescriptor.version=release%2F1&versionDescriptor.versionType=branch&api-version=5.0")
        );
        // Signed in as Git signs in: Basic, the username and the token.
        assert!(asked[0].headers.contains(&(
            "Authorization".to_string(),
            "Basic YWRhOnBhdC1zZWNyZXQ=".to_string()
        )));
        Ok(())
    }

    #[tokio::test]
    async fn a_tree_too_large_for_one_answer_is_read_a_folder_at_a_time(
    ) -> Result<(), CodeHostHttpError> {
        let (transport, api) = api(|folder, recursion| match (folder, recursion) {
            ("/", "Full") | ("/docs", _) => Err(CodeHostHttpErrorKind::TooLarge),
            ("/", "OneLevel") => Ok(entries(&[
                ("/", "tree"),
                ("/README.md", "blob"),
                ("/src", "tree"),
                ("/docs", "tree"),
            ])),
            ("/src", "Full") => Ok(entries(&[("/src", "tree"), ("/src/app.ts", "blob")])),
            _ => Ok(entries(&[])),
        });
        let api =
            api.ok_or_else(|| CodeHostHttpError::new(CodeHostHttpErrorKind::NotAllowed, "no api"))?;
        // A folder too large even one level at a time is left out; the rest is read.
        assert_eq!(
            api.tree_paths("abc1234", true).await?,
            vec!["README.md".to_string(), "src/app.ts".to_string()]
        );
        let asked = transport
            .asked
            .lock()
            .map(|asked| asked.len())
            .unwrap_or_default();
        assert_eq!(asked, 5);
        Ok(())
    }

    #[tokio::test]
    async fn a_root_too_large_one_level_at_a_time_reads_no_tree() {
        let (_, api) = api(|_, _| Err(CodeHostHttpErrorKind::TooLarge));
        let refused = match api {
            Some(api) => api.tree_paths("main", false).await.err(),
            None => None,
        };
        assert_eq!(
            refused.map(|error| error.kind),
            Some(CodeHostHttpErrorKind::TooLarge)
        );
    }

    #[test]
    fn only_a_repository_on_azure_devops_is_read_with_it() {
        let (_, api) = api(|_, _| Ok(entries(&[])));
        assert_eq!(
            api.map(|api| api.repository().project_name.clone()),
            Some("Shop".to_string())
        );
        #[derive(Debug)]
        struct Nowhere;
        #[async_trait::async_trait]
        impl CodeHostTransport for Nowhere {
            async fn send(
                &self,
                _request: CodeHostHttpRequest,
            ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
                Err(CodeHostHttpError::new(
                    CodeHostHttpErrorKind::NotAllowed,
                    "no",
                ))
            }
        }
        assert!(AzureDevOpsApi::for_clone_url(
            "https://git.example.com/team/app.git",
            "ada",
            "pat",
            Arc::new(Nowhere)
        )
        .is_none());
    }

    #[test]
    fn an_entry_is_a_file_a_folder_or_neither() {
        let read = |raw: Value| Item::read(&raw);
        assert_eq!(
            read(serde_json::json!({ "path": "/src/app.ts", "gitObjectType": "blob" })),
            Some(Item {
                scope_path: "/src/app.ts".to_string(),
                path: "src/app.ts".to_string(),
                is_file: true,
                is_folder: false,
            })
        );
        let folder = read(serde_json::json!({ "path": "/src", "gitObjectType": "tree" }));
        assert_eq!(
            folder.map(|item| (item.is_file, item.is_folder)),
            Some((false, true))
        );
        // A submodule is neither; an older server's entry says isFolder instead.
        let submodule =
            read(serde_json::json!({ "path": "/vendor/lib", "gitObjectType": "commit" }));
        assert_eq!(
            submodule.map(|item| (item.is_file, item.is_folder)),
            Some((false, false))
        );
        let old = read(serde_json::json!({ "path": "/docs", "isFolder": true }));
        assert_eq!(
            old.map(|item| (item.is_file, item.is_folder)),
            Some((false, true))
        );
        assert_eq!(read(serde_json::json!({ "path": "src/app.ts" })), None);
        assert_eq!(read(serde_json::json!("/src")), None);
    }

    /// Azure DevOps' Items, answering a file read by its query: `answer` gives the status and
    /// body Azure DevOps answers with.
    struct FakeFile {
        answer: fn(&BTreeMap<String, String>) -> (u16, serde_json::Value),
        asked: Mutex<Vec<BTreeMap<String, String>>>,
    }

    impl std::fmt::Debug for FakeFile {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("FakeFile")
        }
    }

    #[async_trait::async_trait]
    impl CodeHostTransport for FakeFile {
        async fn send(
            &self,
            request: CodeHostHttpRequest,
        ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
            let url = reqwest::Url::parse(&request.url)
                .map_err(|_| CodeHostHttpError::new(CodeHostHttpErrorKind::NotAllowed, "no"))?;
            let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
            if let Ok(mut asked) = self.asked.lock() {
                asked.push(query.clone());
            }
            let (status, body) = (self.answer)(&query);
            Ok(CodeHostHttpResponse::new(
                status,
                body.to_string(),
                BTreeMap::new(),
            ))
        }
    }

    fn file_api(
        answer: fn(&BTreeMap<String, String>) -> (u16, serde_json::Value),
    ) -> Result<(Arc<FakeFile>, AzureDevOpsApi), CodeHostHttpError> {
        let transport = Arc::new(FakeFile {
            answer,
            asked: Mutex::default(),
        });
        AzureDevOpsApi::for_clone_url(REPOSITORY, "ada", "pat-secret", transport.clone())
            .map(|api| (transport, api.with_back_off(|_| Duration::ZERO)))
            .ok_or_else(|| CodeHostHttpError::new(CodeHostHttpErrorKind::NotAllowed, "no api"))
    }

    /// A file as Azure DevOps answers it, at the path asked.
    fn file(query: &BTreeMap<String, String>, content: &str) -> serde_json::Value {
        serde_json::json!({
            "objectId": "61a86fdaa79e5c6f5fb6e4026508489feb6ed92c",
            "gitObjectType": "blob",
            "path": query.get("path"),
            "content": content,
            "contentMetadata": { "encoding": 65001, "contentType": "text/plain" },
        })
    }

    fn asked(transport: &FakeFile) -> Vec<BTreeMap<String, String>> {
        transport
            .asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn a_file_is_its_text_at_the_branch() -> Result<(), CodeHostHttpError> {
        let (transport, api) = file_api(|query| {
            (
                200,
                file(
                    query,
                    "export const charge = 1;\nexport const refund = 2;\n",
                ),
            )
        })?;
        assert_eq!(
            api.file_text("main", false, "src/billing/charge.ts")
                .await?,
            Some("export const charge = 1;\nexport const refund = 2;\n".to_string())
        );
        let query = asked(&transport).remove(0);
        assert_eq!(
            query,
            BTreeMap::from(
                [
                    ("path", "/src/billing/charge.ts"),
                    ("includeContent", "true"),
                    ("includeContentMetadata", "true"),
                    ("versionDescriptor.version", "main"),
                    ("versionDescriptor.versionType", "branch"),
                    ("api-version", "5.0"),
                ]
                .map(|(key, value)| (key.to_string(), value.to_string()))
            )
        );
        // At a commit, it says so.
        api.file_text("61a86fd", true, "src/app.ts").await?;
        assert_eq!(
            asked(&transport)[1].get("versionDescriptor.versionType"),
            Some(&"commit".to_string())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_path_is_sent_whole_and_a_leading_slash_is_not_doubled(
    ) -> Result<(), CodeHostHttpError> {
        let (transport, api) = file_api(|query| (200, file(query, "x\n")))?;
        api.file_text("feature/a&b", false, "src/Billing/Charge Card#1 & more?.cs")
            .await?;
        api.file_text("main", false, "/README.md").await?;
        let asked = asked(&transport);
        assert_eq!(
            asked[0].get("path"),
            Some(&"/src/Billing/Charge Card#1 & more?.cs".to_string())
        );
        assert_eq!(
            asked[0].get("versionDescriptor.version"),
            Some(&"feature/a&b".to_string())
        );
        assert_eq!(asked[1].get("path"), Some(&"/README.md".to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_file_or_a_file_on_a_missing_branch_is_none() -> Result<(), CodeHostHttpError>
    {
        let (transport, api) = file_api(|_| {
            (
                404,
                serde_json::json!({
                    "message": "TF401174: The item '/src/missing.ts' could not be found in the repository 'checkout' at the version specified by '<Branch: main >'.",
                    "typeKey": "GitItemNotFoundException",
                }),
            )
        })?;
        assert_eq!(api.file_text("main", false, "src/missing.ts").await?, None);
        // 404 is no reason to try again.
        assert_eq!(asked(&transport).len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_path_names_no_file_and_nothing_is_asked() -> Result<(), CodeHostHttpError> {
        let (transport, api) = file_api(|query| (200, file(query, "")))?;
        assert_eq!(api.file_text("main", false, "/").await?, None);
        assert_eq!(api.file_text("main", false, "").await?, None);
        assert!(asked(&transport).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_binary_file_is_none_as_azure_devops_marks_it_or_by_its_nul_bytes(
    ) -> Result<(), CodeHostHttpError> {
        let (_, marked) = file_api(|query| {
            (
                200,
                serde_json::json!({
                    "gitObjectType": "blob",
                    "path": query.get("path"),
                    "content": "PNG...",
                    "contentMetadata": { "contentType": "image/png", "isBinary": true, "isImage": true },
                }),
            )
        })?;
        assert_eq!(
            marked.file_text("main", false, "assets/logo.png").await?,
            None
        );
        let (_, unmarked) = file_api(|_| {
            (
                200,
                serde_json::json!({
                    "gitObjectType": "blob",
                    "path": "/bin/tool",
                    "content": "\u{7f}ELF\u{2}\u{1}\u{1}\u{0}\u{0}\u{0}",
                }),
            )
        })?;
        assert_eq!(unmarked.file_text("main", false, "bin/tool").await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_folder_or_a_submodule_is_no_file() -> Result<(), CodeHostHttpError> {
        let (_, tree) = file_api(|_| {
            (
                200,
                serde_json::json!({ "gitObjectType": "tree", "path": "/src", "isFolder": true }),
            )
        })?;
        assert_eq!(tree.file_text("main", false, "src").await?, None);
        let (_, older) =
            file_api(|_| (200, serde_json::json!({ "path": "/src", "isFolder": true })))?;
        assert_eq!(older.file_text("main", false, "src").await?, None);
        let (_, submodule) = file_api(|_| {
            (
                200,
                serde_json::json!({ "gitObjectType": "commit", "path": "/vendor/payments" }),
            )
        })?;
        assert_eq!(
            submodule
                .file_text("main", false, "vendor/payments")
                .await?,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_file_is_empty_text_and_an_answer_without_contents_is_an_error(
    ) -> Result<(), CodeHostHttpError> {
        let (_, empty) = file_api(|query| (200, file(query, "")))?;
        assert_eq!(
            empty.file_text("main", false, "src/.keep").await?,
            Some(String::new())
        );
        let (_, without) = file_api(|_| {
            (
                200,
                serde_json::json!({ "gitObjectType": "blob", "path": "/src/app.ts" }),
            )
        })?;
        let refused = without.file_text("main", false, "src/app.ts").await.err();
        assert_eq!(
            refused.map(|error| (error.kind, error.message)),
            Some((
                CodeHostHttpErrorKind::BadResponse,
                "Azure DevOps answered for src/app.ts without its contents.".to_string()
            ))
        );
        // A listing, not an item: said to be no answer of its API.
        let (_, listing) = file_api(|_| (200, serde_json::json!([{ "path": "/src" }])))?;
        let refused = listing.file_text("main", false, "src/app.ts").await.err();
        assert_eq!(
            refused.map(|error| error.kind),
            Some(CodeHostHttpErrorKind::BadResponse)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_token_azure_devops_refuses_is_a_refusal_for_a_file_too(
    ) -> Result<(), CodeHostHttpError> {
        let (_, api) = file_api(|_| (401, serde_json::json!({ "message": "Unauthorized" })))?;
        let refused = api.file_text("main", false, "src/app.ts").await.err();
        assert_eq!(
            refused.map(|error| error.kind),
            Some(CodeHostHttpErrorKind::Unauthorized)
        );
        Ok(())
    }

    #[test]
    fn a_path_is_inside_a_folder_only_below_it() {
        assert!(is_inside("/src", "/"));
        assert!(!is_inside("/", "/"));
        assert!(is_inside("/src/app", "/src"));
        assert!(!is_inside("/src", "/src"));
        assert!(!is_inside("/srcs/app", "/src"));
    }
}
