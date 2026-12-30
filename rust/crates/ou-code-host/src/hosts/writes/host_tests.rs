//! GitLab's and Forgejo's writes, checked by what was sent: the branch made once, each file's
//! version read, and one commit of whole files held to them as they were read - refused,
//! writing nothing, when one moved.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{json, Value};

use super::*;
use crate::hosts::forgejo::ForgejoApi;
use crate::hosts::gitlab::GitLabApi;
use crate::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod, CodeHostHttpRequest,
    CodeHostHttpResponse, CodeHostTransport,
};

const SHA_LAST: &str = "1111111111111111111111111111111111111111";
const SHA_MADE: &str = "2222222222222222222222222222222222222222";

/// One request the server was sent: its method, address and body.
#[derive(Debug, Clone, PartialEq)]
struct Sent {
    method: CodeHostHttpMethod,
    url: String,
    body: Value,
}

/// A server of the test's own: each answer goes to the first request of its method whose
/// address holds its key - each answer once, in order, so one address can answer differently
/// the second time; anything else is a 404.
#[derive(Debug, Default)]
struct Scripted {
    answers: Mutex<Vec<(CodeHostHttpMethod, String, u16, Value)>>,
    sent: Mutex<Vec<Sent>>,
}

impl Scripted {
    fn new(answers: Vec<(CodeHostHttpMethod, &str, u16, Value)>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(
                answers
                    .into_iter()
                    .map(|(method, key, status, body)| (method, key.to_string(), status, body))
                    .collect(),
            ),
            sent: Mutex::new(Vec::new()),
        })
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent
            .lock()
            .map(|sent| sent.clone())
            .unwrap_or_default()
    }

    /// What was sent with `method` to an address holding `key`.
    fn bodies(&self, method: CodeHostHttpMethod, key: &str) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|sent| sent.method == method && sent.url.contains(key))
            .map(|sent| sent.body)
            .collect()
    }
}

#[async_trait::async_trait]
impl CodeHostTransport for Scripted {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if let Ok(mut sent) = self.sent.lock() {
            sent.push(Sent {
                method: request.method,
                url: request.url.clone(),
                body: request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_str(body).ok())
                    .unwrap_or(Value::Null),
            });
        }
        let answer = self.answers.lock().ok().and_then(|mut answers| {
            let found = answers.iter().position(|(method, key, _, _)| {
                *method == request.method && request.url.contains(key.as_str())
            })?;
            Some(answers.remove(found))
        });
        let (status, body) = answer.map_or((404, json!({})), |(_, _, status, body)| (status, body));
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

fn no_wait(_: u32) -> std::time::Duration {
    std::time::Duration::ZERO
}

fn gitlab(server: &Arc<Scripted>) -> GitLabApi {
    GitLabApi::new("https://gitlab.example.com", "glpat-x", server.clone()).with_back_off(no_wait)
}

fn forgejo(server: &Arc<Scripted>) -> ForgejoApi {
    ForgejoApi::new(
        "https://code.example.com",
        "token-x",
        server.clone(),
        Some("Forgejo"),
    )
    .with_back_off(no_wait)
}

fn base64_of(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

fn write(path: &str, content: &str) -> CodeHostFileWrite {
    CodeHostFileWrite {
        file_path: path.to_string(),
        content: content.to_string(),
    }
}

fn held(path: &str, blob_sha: Option<&str>, last_commit_id: Option<&str>) -> CodeHostFileExpected {
    CodeHostFileExpected {
        file_path: path.to_string(),
        blob_sha: blob_sha.map(str::to_string),
        last_commit_id: last_commit_id.map(str::to_string),
    }
}

#[tokio::test]
async fn gitlab_commits_whole_files_held_to_the_last_commit_that_changed_each() {
    use CodeHostHttpMethod::{Get, Post};
    let server = Scripted::new(vec![
        (
            Get,
            "/repository/files/src%2Fnew.ts?ref=revert",
            200,
            json!({ "blob_id": "b3" }),
        ),
        (
            Post,
            "/projects/7/repository/commits",
            201,
            json!({ "id": SHA_MADE, "web_url": "https://gitlab.example.com/acme/web/-/commit/2222" }),
        ),
    ]);
    let made = gitlab(&server)
        .commit_files(
            "7",
            "revert",
            "Revert \"Fix it\" (!42)",
            &[
                write("src/cart.ts", "a\n"),
                write("src/gone.ts", "b\n"),
                write("src/new.ts", "c\n"),
            ],
            &[
                held("src/cart.ts", Some("b1"), Some(SHA_LAST)),
                held("src/gone.ts", None, None),
            ],
        )
        .await;
    assert_eq!(
        made,
        Ok(CodeHostCommitMade {
            commit_sha: SHA_MADE.to_string(),
            html_url: "https://gitlab.example.com/acme/web/-/commit/2222".to_string(),
        })
    );
    assert_eq!(
        server.bodies(Post, "/repository/commits"),
        [json!({
            "branch": "revert",
            "commit_message": "Revert \"Fix it\" (!42)",
            "actions": [
                // Held: updated only while its last commit is still the one read.
                { "action": "update", "file_path": "src/cart.ts", "content": base64_of("a\n"), "encoding": "base64", "last_commit_id": SHA_LAST },
                // Held as not there: created only while it is still not there.
                { "action": "create", "file_path": "src/gone.ts", "content": base64_of("b\n"), "encoding": "base64" },
                // Not held: looked for, and written as GitLab has it now.
                { "action": "update", "file_path": "src/new.ts", "content": base64_of("c\n"), "encoding": "base64" },
            ],
        })]
    );
    // Only the file it was not held to was looked for.
    assert_eq!(server.bodies(Get, "/repository/files/").len(), 1);
}

#[tokio::test]
async fn gitlab_refuses_a_commit_whose_file_moved_since_it_was_read() {
    use CodeHostHttpMethod::Post;
    let server = Scripted::new(vec![(
        Post,
        "/repository/commits",
        400,
        json!({ "message": "You are attempting to update a file that has changed since you started editing it." }),
    )]);
    let refused = gitlab(&server)
        .commit_files(
            "7",
            "revert",
            "Revert",
            &[write("src/cart.ts", "a\n")],
            &[held("src/cart.ts", Some("b1"), Some(SHA_LAST))],
        )
        .await;
    assert_eq!(
        refused.map_err(|error| (error.kind, error.message)),
        Err((
            CodeHostHttpErrorKind::FilesMoved,
            "The files changed after they were read: GitLab refused the commit: a file it writes changed on the branch after it was read. Files: src/cart.ts.".to_string()
        ))
    );
    // A commit held to nothing is refused in GitLab's own words.
    let server = Scripted::new(vec![(
        Post,
        "/repository/commits",
        400,
        json!({ "message": "A file with this name already exists" }),
    )]);
    let refused = gitlab(&server)
        .commit_files("7", "revert", "Revert", &[write("src/cart.ts", "a\n")], &[])
        .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| !error.message.starts_with(FILES_MOVED_MESSAGE)
                && error.message.contains("already exists")),
        "{refused:?}"
    );
}

#[tokio::test]
async fn gitlab_makes_a_branch_only_where_none_of_its_name_is() {
    use CodeHostHttpMethod::{Get, Post};
    // Not there: made from the base branch.
    let server = Scripted::new(vec![(
        Post,
        "/projects/7/repository/branches",
        201,
        json!({ "name": "revert" }),
    )]);
    assert_eq!(
        gitlab(&server).create_branch("7", "revert", "main").await,
        Ok(true)
    );
    assert_eq!(
        server.bodies(Post, "/repository/branches"),
        [json!({ "branch": "revert", "ref": "main" })]
    );
    // There already: false, and nothing made.
    let server = Scripted::new(vec![(
        Get,
        "/repository/branches/revert",
        200,
        json!({ "name": "revert", "commit": { "id": SHA_LAST }, "protected": false }),
    )]);
    assert_eq!(
        gitlab(&server).create_branch("7", "revert", "main").await,
        Ok(false)
    );
    assert!(server.bodies(Post, "/repository/branches").is_empty());
    // Made by someone else meanwhile: GitLab's 400, and the branch there now.
    let server = Scripted::new(vec![
        (
            Get,
            "/repository/branches/revert",
            404,
            json!({ "message": "404 Branch Not Found" }),
        ),
        (
            Post,
            "/repository/branches",
            400,
            json!({ "message": "Branch already exists" }),
        ),
        (
            Get,
            "/repository/branches/revert",
            200,
            json!({ "name": "revert", "commit": { "id": SHA_LAST } }),
        ),
    ]);
    assert_eq!(
        gitlab(&server).create_branch("7", "revert", "main").await,
        Ok(false)
    );
    // A branch's head and protection.
    let server = Scripted::new(vec![(
        Get,
        "/repository/branches/feature%2Fx",
        200,
        json!({ "name": "feature/x", "commit": { "id": SHA_LAST }, "protected": true }),
    )]);
    assert_eq!(
        gitlab(&server).branch("7", "feature/x").await,
        Ok(Some(CodeHostBranch {
            name: "feature/x".to_string(),
            head_sha: SHA_LAST.to_string(),
            is_protected: true,
        }))
    );
}

#[tokio::test]
async fn gitlab_reads_a_files_text_and_version_where_it_is() {
    use CodeHostHttpMethod::Get;
    let server = Scripted::new(vec![
        (
            Get,
            "/repository/files/src%2Fcart.ts?ref=main",
            200,
            json!({ "content": base64_of("a\n"), "encoding": "base64", "blob_id": "b1", "last_commit_id": SHA_LAST }),
        ),
        (
            Get,
            "/repository/files/src%2Fcart.ts?ref=main",
            200,
            json!({ "content": base64_of("a\n"), "encoding": "base64", "blob_id": "b1", "last_commit_id": SHA_LAST }),
        ),
    ]);
    let api = gitlab(&server);
    assert_eq!(
        api.file_content("7", "main", "src/cart.ts").await,
        Ok(Some(CodeHostFileContent {
            content: "a\n".to_string(),
            blob_sha: Some("b1".to_string()),
        }))
    );
    assert_eq!(
        api.file_version("7", "main", "src/cart.ts").await,
        Ok(Some(CodeHostFileVersion {
            blob_sha: "b1".to_string(),
            last_commit_id: Some(SHA_LAST.to_string()),
        }))
    );
    assert_eq!(api.file_version("7", "main", "src/none.ts").await, Ok(None));
    assert_eq!(api.file_content("7", "main", "src/none.ts").await, Ok(None));
}

#[tokio::test]
async fn forgejo_commits_whole_files_held_to_the_blob_each_replaces() {
    use CodeHostHttpMethod::{Get, Post};
    let server = Scripted::new(vec![
        (
            Get,
            "/repos/acme/web/contents/src/new.ts?ref=revert",
            200,
            json!({ "type": "file", "sha": "b3" }),
        ),
        (
            Post,
            "/repos/acme/web/contents",
            201,
            json!({ "commit": { "sha": SHA_MADE, "html_url": "https://code.example.com/acme/web/commit/2222" } }),
        ),
    ]);
    let made = forgejo(&server)
        .commit_files(
            "acme",
            "web",
            "revert",
            "Revert \"Fix it\" (#42)",
            &[
                write("src/cart.ts", "a\n"),
                write("src/gone.ts", "b\n"),
                write("src/new.ts", "c\n"),
            ],
            &[
                held("src/cart.ts", Some("b1"), None),
                held("src/gone.ts", None, None),
            ],
        )
        .await;
    assert_eq!(made.map(|made| made.commit_sha), Ok(SHA_MADE.to_string()));
    assert_eq!(
        server.bodies(Post, "/repos/acme/web/contents"),
        [json!({
            "branch": "revert",
            "message": "Revert \"Fix it\" (#42)",
            "files": [
                { "operation": "update", "path": "src/cart.ts", "content": base64_of("a\n"), "sha": "b1" },
                { "operation": "create", "path": "src/gone.ts", "content": base64_of("b\n") },
                { "operation": "update", "path": "src/new.ts", "content": base64_of("c\n"), "sha": "b3" },
            ],
        })]
    );
}

#[tokio::test]
async fn forgejo_refuses_a_commit_whose_file_moved_and_says_what_an_old_server_lacks() {
    use CodeHostHttpMethod::Post;
    let server = Scripted::new(vec![(
        Post,
        "/repos/acme/web/contents",
        409,
        json!({ "message": "sha does not match [given: b1, expected: b9]" }),
    )]);
    let refused = forgejo(&server)
        .commit_files(
            "acme",
            "web",
            "revert",
            "Revert",
            &[write("src/cart.ts", "a\n")],
            &[held("src/cart.ts", Some("b1"), None)],
        )
        .await;
    assert_eq!(
        refused.map_err(|error| (error.kind, error.message)),
        Err((
            CodeHostHttpErrorKind::FilesMoved,
            "The files changed after they were read: Forgejo refused the commit: a file it writes changed on the branch after it was read. Files: src/cart.ts.".to_string()
        ))
    );
    // A server older than 1.20 has no route for several files at once.
    let server = Scripted::new(vec![]);
    let refused = forgejo(&server)
        .commit_files(
            "acme",
            "web",
            "revert",
            "Revert",
            &[write("src/cart.ts", "a\n")],
            &[held("src/cart.ts", Some("b1"), None)],
        )
        .await;
    assert_eq!(
        refused.map_err(|error| error.message),
        Err("Forgejo did not take the commit. Writing several files in one commit needs Forgejo or Gitea 1.20 or later.".to_string())
    );
}

#[tokio::test]
async fn forgejo_makes_a_branch_once_and_reads_a_files_version() {
    use CodeHostHttpMethod::{Get, Post};
    let server = Scripted::new(vec![
        (
            Post,
            "/repos/acme/web/branches",
            201,
            json!({ "name": "revert" }),
        ),
        (
            Post,
            "/repos/acme/web/branches",
            409,
            json!({ "message": "The branch already exists." }),
        ),
        (
            Get,
            "/repos/acme/web/contents/src/cart.ts?ref=main",
            200,
            json!({ "type": "file", "content": base64_of("a\n"), "sha": "b1" }),
        ),
        (
            Get,
            "/repos/acme/web/contents/src?ref=main",
            200,
            json!([{ "type": "file", "name": "cart.ts" }]),
        ),
        (
            Get,
            "/repos/acme/web/branches/main",
            200,
            json!({ "name": "main", "commit": { "id": SHA_LAST }, "protected": true }),
        ),
    ]);
    let api = forgejo(&server);
    assert_eq!(
        api.create_branch("acme", "web", "revert", "main").await,
        Ok(true)
    );
    assert_eq!(
        api.create_branch("acme", "web", "revert", "main").await,
        Ok(false)
    );
    assert_eq!(
        server.bodies(Post, "/repos/acme/web/branches")[0],
        json!({ "new_branch_name": "revert", "old_ref_name": "main", "old_branch_name": "main" })
    );
    assert_eq!(
        api.file_content("acme", "web", "main", "src/cart.ts").await,
        Ok(Some(CodeHostFileContent {
            content: "a\n".to_string(),
            blob_sha: Some("b1".to_string()),
        }))
    );
    // A folder is no file to write over.
    assert!(api
        .file_sha("acme", "web", "main", "src")
        .await
        .is_err_and(|error| error.message == "src is a folder in the repository, not a file."));
    assert_eq!(
        api.file_sha("acme", "web", "main", "src/none.ts").await,
        Ok(None)
    );
    assert_eq!(
        api.branch("acme", "web", "main").await,
        Ok(Some(CodeHostBranch {
            name: "main".to_string(),
            head_sha: SHA_LAST.to_string(),
            is_protected: true,
        }))
    );
    assert_eq!(api.branch("acme", "web", "gone").await, Ok(None));
}
