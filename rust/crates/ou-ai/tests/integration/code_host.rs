//! A code host for the tests: one repository, `acme/shop`, kept in memory, which answers what
//! OneUptime asks of GitHub, GitLab and Forgejo (or Gitea) as each of them does. A commit held
//! to a file that changed since is refused in that host's own words, and writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_changes::install_code_changes;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_reads::install_repository_readers;
use ou_ai::code_task::{CodeTaskApiState, RepositoryReaders};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::GitHubApp;
use ou_base_api::InMemoryAuthResolver;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha1::{Digest as _, Sha1};
use sqlx::PgPool;
use uuid::Uuid;

type Failure = Box<dyn std::error::Error>;

/// The hosts whose repositories OneUptime writes, each spoken to in its own way.
pub(crate) const HOSTS: [CodeRepositoryType; 3] = [
    CodeRepositoryType::GitHub,
    CodeRepositoryType::GitLab,
    CodeRepositoryType::Forgejo,
];
/// The installation of the GitHub App that the project is bound to.
const INSTALLATION: &str = "9999";
/// The accounts the hosts know.
const PEOPLE: [&str; 2] = ["ana", "ben"];
const OWNER: &str = "acme";
const NAME: &str = "shop";

/// A git object's id over `bytes`: a blob's is a file's version.
fn git_id(kind: &str, bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", bytes.len()));
    hash.update(bytes);
    hex::encode(hash.finalize())
}

#[derive(Debug, Clone)]
struct KeptFile {
    content: String,
    /// The last commit that changed it.
    changed_in: String,
}

impl KeptFile {
    fn blob(&self) -> String {
        git_id("blob", self.content.as_bytes())
    }
}

type Files = BTreeMap<String, KeptFile>;

#[derive(Debug, Clone)]
struct Commit {
    message: String,
    parent: Option<String>,
    tree: String,
}

/// A pull (or merge) request opened here.
#[derive(Debug, Clone, Default)]
pub(crate) struct OpenedHere {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) head: String,
    pub(crate) base: String,
    /// The people and teams asked for a review.
    pub(crate) reviewers: Vec<String>,
}

/// A file somebody else pushes: its branch, its path and its text.
type Push = (String, String, String);

#[derive(Debug, Default)]
struct Repository {
    default_branch: String,
    branches: BTreeMap<String, String>,
    protected: BTreeSet<String>,
    commits: BTreeMap<String, Commit>,
    trees: BTreeMap<String, Files>,
    blobs: BTreeMap<String, String>,
    pull_requests: Vec<OpenedHere>,
    /// Pushed once the next file was read.
    after_next_read: Option<Push>,
    /// Pushed just before the next commit is taken.
    before_next_commit: Option<Push>,
    /// Files whose reads fail.
    unreadable: BTreeSet<String>,
    /// How many of the next branches made here are already there.
    names_taken: usize,
}

/// One answer: its status and its JSON.
type Answer = (u16, Value);

fn refused(status: u16, message: &str) -> Answer {
    (status, json!({ "message": message }))
}

fn not_found() -> Answer {
    refused(404, "Not Found")
}

fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or_default()
}

fn decoded(body: &Value) -> String {
    STANDARD
        .decode(text(body, "content"))
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

impl Repository {
    /// The files at a branch or a commit.
    fn files_at(&self, reference: &str) -> Option<&Files> {
        let commit = self
            .branches
            .get(reference)
            .map_or(reference, String::as_str);
        self.trees.get(&self.commits.get(commit)?.tree)
    }

    fn file_at(&self, reference: &str, path: &str) -> Option<&KeptFile> {
        self.files_at(reference)?.get(path)
    }

    /// A commit of these files after `parent`, on no branch yet.
    fn commit(&mut self, parent: Option<String>, message: &str, files: Files) -> String {
        let made = self.commits.len();
        let tree = git_id("tree", made.to_string().as_bytes());
        let id = git_id("commit", format!("{made} {message}").as_bytes());
        self.trees.insert(tree.clone(), files);
        self.commits.insert(
            id.clone(),
            Commit {
                message: message.to_string(),
                parent,
                tree,
            },
        );
        id
    }

    /// One commit on `branch` that writes these files whole.
    fn write(&mut self, branch: &str, message: &str, writes: &[(String, String)]) -> String {
        let parent = self.branches.get(branch).cloned();
        let files = self.files_at(branch).cloned().unwrap_or_default();
        let id = self.commit(parent, message, files);
        if let Some(files) = self
            .commits
            .get(&id)
            .and_then(|commit| self.trees.get_mut(&commit.tree))
        {
            for (path, content) in writes {
                let file = KeptFile {
                    content: content.clone(),
                    changed_in: id.clone(),
                };
                files.insert(path.clone(), file);
            }
        }
        self.branches.insert(branch.to_string(), id.clone());
        id
    }

    fn push(&mut self, (branch, path, content): Push) {
        self.write(&branch, "Somebody else's change", &[(path, content)]);
    }

    /// The branch's name, head and protection, its head under this host's name for it.
    fn branch(&self, name: &str, id: &str) -> Answer {
        match self.branches.get(name) {
            Some(head) => (
                200,
                json!({
                    "name": name,
                    "commit": { id: head },
                    "protected": self.protected.contains(name),
                }),
            ),
            None => not_found(),
        }
    }

    /// Makes a branch at `from`: whether it is new. One whose name was taken is there as well,
    /// made by somebody else.
    fn make_branch(&mut self, name: &str, from: &str) -> bool {
        if self.branches.contains_key(name) {
            return false;
        }
        let head = self
            .branches
            .get(from)
            .cloned()
            .unwrap_or_else(|| from.to_string());
        self.branches.insert(name.to_string(), head);
        let is_new = self.names_taken == 0;
        self.names_taken = self.names_taken.saturating_sub(1);
        is_new
    }

    /// The answer about a file, made of it by `read`.
    fn read_file(
        &mut self,
        reference: &str,
        path: &str,
        read: impl Fn(&KeptFile) -> Value,
    ) -> Answer {
        if self.unreadable.contains(path) {
            return refused(500, "The server failed.");
        }
        let answer = self
            .file_at(reference, path)
            .map_or_else(not_found, |file| (200, read(file)));
        if let Some(push) = self.after_next_read.take() {
            self.push(push);
        }
        answer
    }

    fn open_pull_request(&mut self, title: &str, body: &str, head: &str, base: &str) -> usize {
        self.pull_requests.push(OpenedHere {
            title: title.to_string(),
            body: body.to_string(),
            head: head.to_string(),
            base: base.to_string(),
            reviewers: Vec::new(),
        });
        self.pull_requests.len()
    }

    /// Asks the people and teams of `asked` to review the pull request of this number.
    fn ask_reviewers(&mut self, number: &str, asked: Vec<String>) {
        let index = number.parse::<usize>().unwrap_or_default().wrapping_sub(1);
        if let Some(opened) = self.pull_requests.get_mut(index) {
            opened.reviewers.extend(asked);
        }
    }

    /// The names under these keys of `body`.
    fn names(body: &Value, keys: &[&str]) -> Vec<String> {
        keys.iter()
            .filter_map(|key| body[*key].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    /// GitHub's REST API.
    fn on_github(&mut self, method: &str, parts: &[&str], reference: &str, body: &Value) -> Answer {
        let rest = match parts {
            ["app", "installations", _, "access_tokens"] => {
                return (201, json!({ "token": "ghs_of_the_tests" }));
            }
            ["repos", OWNER, NAME, rest @ ..] => rest,
            _ => return not_found(),
        };
        match (method, rest) {
            ("GET", []) => (200, json!({ "default_branch": self.default_branch })),
            ("GET", ["branches", name @ ..]) => self.branch(&name.join("/"), "sha"),
            ("GET", ["contents", path @ ..]) => {
                self.read_file(reference, &path.join("/"), |file| {
                    json!({
                        "type": "file",
                        "encoding": "base64",
                        "content": STANDARD.encode(&file.content),
                        "sha": file.blob(),
                    })
                })
            }
            ("POST", ["git", "refs"]) => {
                let name = text(body, "ref").trim_start_matches("refs/heads/");
                match self.make_branch(name, text(body, "sha")) {
                    true => (201, json!({ "ref": body["ref"] })),
                    false => refused(422, "Reference already exists"),
                }
            }
            ("GET", ["git", "ref", "heads", name @ ..]) => match self.branches.get(&name.join("/"))
            {
                Some(head) => (200, json!({ "object": { "sha": head } })),
                None => not_found(),
            },
            ("GET", ["git", "commits", id]) => match self.commits.get(*id) {
                Some(commit) => (200, json!({ "tree": { "sha": commit.tree } })),
                None => not_found(),
            },
            ("GET", ["git", "trees", id]) => match self.trees.get(*id).or(self.files_at(id)) {
                Some(files) => {
                    let entries: Vec<Value> = files
                        .iter()
                        .map(|(path, file)| {
                            json!({ "path": path, "mode": "100644", "type": "blob", "sha": file.blob() })
                        })
                        .collect();
                    (200, json!({ "tree": entries, "truncated": false }))
                }
                None => not_found(),
            },
            ("POST", ["git", "blobs"]) => {
                let content = decoded(body);
                let id = git_id("blob", content.as_bytes());
                self.blobs.insert(id.clone(), content);
                (201, json!({ "sha": id }))
            }
            ("POST", ["git", "trees"]) => {
                let mut files = self
                    .trees
                    .get(text(body, "base_tree"))
                    .cloned()
                    .unwrap_or_default();
                for entry in body["tree"].as_array().into_iter().flatten() {
                    let Some(content) = self.blobs.get(text(entry, "sha")).cloned() else {
                        return refused(422, "tree.sha is not valid");
                    };
                    let file = KeptFile {
                        content,
                        changed_in: String::new(),
                    };
                    files.insert(text(entry, "path").to_string(), file);
                }
                let id = git_id("tree", format!("made {}", self.trees.len()).as_bytes());
                self.trees.insert(id.clone(), files);
                (201, json!({ "sha": id }))
            }
            ("POST", ["git", "commits"]) => {
                let files = self.trees.get(text(body, "tree")).cloned();
                let parent = body["parents"][0].as_str().map(str::to_string);
                let id = self.commit(parent, text(body, "message"), files.unwrap_or_default());
                (201, json!({ "sha": id }))
            }
            ("PATCH", ["git", "refs", "heads", name @ ..]) => {
                if let Some(push) = self.before_next_commit.take() {
                    self.push(push);
                }
                let (name, id) = (name.join("/"), text(body, "sha"));
                let parent = self
                    .commits
                    .get(id)
                    .and_then(|commit| commit.parent.clone());
                if parent != self.branches.get(&name).cloned() {
                    return refused(422, "Update is not a fast forward");
                }
                self.branches.insert(name, id.to_string());
                (200, json!({ "object": { "sha": id } }))
            }
            ("POST", ["pulls"]) => {
                let number = self.open_pull_request(
                    text(body, "title"),
                    text(body, "body"),
                    text(body, "head"),
                    text(body, "base"),
                );
                let page = format!("https://github.com/{OWNER}/{NAME}/pull/{number}");
                (
                    201,
                    json!({ "id": 7000 + number, "number": number, "html_url": page, "state": "open" }),
                )
            }
            ("POST", ["pulls", number, "requested_reviewers"]) => {
                self.ask_reviewers(number, Self::names(body, &["reviewers", "team_reviewers"]));
                (201, json!({}))
            }
            _ => not_found(),
        }
    }

    /// GitLab's REST API (v4).
    fn on_gitlab(&mut self, method: &str, parts: &[&str], reference: &str, body: &Value) -> Answer {
        let rest = match parts {
            ["users"] => {
                let id = PEOPLE.iter().position(|name| *name == reference);
                let found =
                    id.map(|id| json!({ "id": id + 1, "username": reference, "state": "active" }));
                return (200, json!(found.into_iter().collect::<Vec<_>>()));
            }
            ["projects", "42", rest @ ..] => rest,
            _ => return not_found(),
        };
        let page = format!("https://gitlab.example.com/{OWNER}/{NAME}");
        match (method, rest) {
            ("GET", []) => (
                200,
                json!({
                    "id": 42,
                    "path": NAME,
                    "path_with_namespace": format!("{OWNER}/{NAME}"),
                    "default_branch": self.default_branch,
                    "web_url": page,
                }),
            ),
            ("GET", ["repository", "branches", name]) => self.branch(name, "id"),
            ("POST", ["repository", "branches"]) => {
                match self.make_branch(text(body, "branch"), text(body, "ref")) {
                    true => (201, json!({ "name": body["branch"] })),
                    false => refused(400, "Branch already exists"),
                }
            }
            ("GET", ["repository", "tree"]) => match self.files_at(reference) {
                Some(files) => {
                    let paths = files.keys();
                    let entries: Vec<Value> = paths
                        .map(|path| json!({ "path": path, "type": "blob" }))
                        .collect();
                    (200, json!(entries))
                }
                None => not_found(),
            },
            ("GET", ["repository", "files", path]) => self.read_file(reference, path, |file| {
                json!({
                    "file_path": path,
                    "encoding": "base64",
                    "content": STANDARD.encode(&file.content),
                    "blob_id": file.blob(),
                    "last_commit_id": file.changed_in,
                })
            }),
            ("POST", ["repository", "commits"]) => {
                if let Some(push) = self.before_next_commit.take() {
                    self.push(push);
                }
                let branch = text(body, "branch");
                let mut writes = Vec::new();
                for action in body["actions"].as_array().into_iter().flatten() {
                    let path = text(action, "file_path");
                    let there = self.file_at(branch, path);
                    let refusal = match (text(action, "action"), there) {
                        ("create", Some(_)) => Some("A file with this name already exists"),
                        ("update", None) => Some("A file with this name doesn't exist"),
                        ("update", Some(file)) if action["last_commit_id"] != file.changed_in => {
                            Some("You are attempting to update a file that has changed since you started editing it.")
                        }
                        _ => None,
                    };
                    if let Some(refusal) = refusal {
                        return refused(400, refusal);
                    }
                    writes.push((path.to_string(), decoded(action)));
                }
                let id = self.write(branch, text(body, "commit_message"), &writes);
                (
                    201,
                    json!({ "id": id, "web_url": format!("{page}/-/commit/{id}") }),
                )
            }
            ("POST", ["merge_requests"]) => {
                let number = self.open_pull_request(
                    text(body, "title"),
                    text(body, "description"),
                    text(body, "source_branch"),
                    text(body, "target_branch"),
                );
                (
                    201,
                    json!({
                        "id": 7000 + number,
                        "iid": number,
                        "web_url": format!("{page}/-/merge_requests/{number}"),
                        "state": "opened",
                    }),
                )
            }
            ("PUT", ["merge_requests", number]) => {
                let asked = body["reviewer_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .filter_map(|id| PEOPLE.get(usize::try_from(id).ok()?.checked_sub(1)?))
                    .map(|name| (*name).to_string())
                    .collect();
                self.ask_reviewers(number, asked);
                (200, json!({}))
            }
            _ => not_found(),
        }
    }

    /// The API of Forgejo and Gitea (v1).
    fn on_forgejo(
        &mut self,
        method: &str,
        parts: &[&str],
        reference: &str,
        body: &Value,
    ) -> Answer {
        let ["repos", OWNER, NAME, rest @ ..] = parts else {
            return not_found();
        };
        let page = format!("https://forgejo.example.com/{OWNER}/{NAME}");
        match (method, rest) {
            ("GET", []) => (
                200,
                json!({
                    "id": 10,
                    "name": NAME,
                    "full_name": format!("{OWNER}/{NAME}"),
                    "owner": { "login": OWNER },
                    "default_branch": self.default_branch,
                    "html_url": page,
                }),
            ),
            ("GET", ["branches", name @ ..]) => self.branch(&name.join("/"), "id"),
            ("POST", ["branches"]) => {
                match self.make_branch(text(body, "new_branch_name"), text(body, "old_ref_name")) {
                    true => (201, json!({ "name": body["new_branch_name"] })),
                    false => refused(409, "The branch already exists."),
                }
            }
            ("GET", ["contents", path @ ..]) => {
                self.read_file(reference, &path.join("/"), |file| {
                    json!({
                        "type": "file",
                        "encoding": "base64",
                        "content": STANDARD.encode(&file.content),
                        "sha": file.blob(),
                    })
                })
            }
            ("POST", ["contents"]) => {
                if let Some(push) = self.before_next_commit.take() {
                    self.push(push);
                }
                let branch = text(body, "branch");
                let mut writes = Vec::new();
                for file in body["files"].as_array().into_iter().flatten() {
                    let path = text(file, "path");
                    let there = self.file_at(branch, path).map(KeptFile::blob);
                    match (text(file, "operation"), there) {
                        ("create", Some(_)) => {
                            let why = format!("repository file already exists [path: {path}]");
                            return refused(422, &why);
                        }
                        ("update", None) => {
                            let why = format!("repository file does not exist [path: {path}]");
                            return refused(404, &why);
                        }
                        ("update", Some(blob)) if file["sha"] != blob => {
                            let given = text(file, "sha");
                            let why =
                                format!("sha does not match [given: {given}, expected: {blob}]");
                            return refused(422, &why);
                        }
                        _ => writes.push((path.to_string(), decoded(file))),
                    }
                }
                let id = self.write(branch, text(body, "message"), &writes);
                let commit = json!({ "sha": id, "html_url": format!("{page}/commit/{id}") });
                (201, json!({ "commit": commit }))
            }
            ("POST", ["pulls"]) => {
                let number = self.open_pull_request(
                    text(body, "title"),
                    text(body, "body"),
                    text(body, "head"),
                    text(body, "base"),
                );
                (
                    201,
                    json!({
                        "id": 7000 + number,
                        "number": number,
                        "html_url": format!("{page}/pulls/{number}"),
                        "state": "open",
                    }),
                )
            }
            ("POST", ["pulls", number, "requested_reviewers"]) => {
                self.ask_reviewers(number, Self::names(body, &["reviewers", "team_reviewers"]));
                (201, json!([]))
            }
            _ => not_found(),
        }
    }
}

/// One host, with the repository it keeps.
#[derive(Debug)]
pub(crate) struct CodeHost {
    kind: CodeRepositoryType,
    kept: Mutex<Repository>,
}

impl CodeHost {
    /// A host whose repository has a `README.md` on `main`, its default branch.
    fn of(kind: CodeRepositoryType) -> Arc<Self> {
        let mut kept = Repository {
            default_branch: "main".to_string(),
            ..Repository::default()
        };
        let readme = ("README.md".to_string(), "# Shop\n".to_string());
        kept.write("main", "Start", &[readme]);
        Arc::new(Self {
            kind,
            kept: Mutex::new(kept),
        })
    }

    /// The answer to one request, `path` being its URL's after the API's own part.
    fn answer(&self, method: &str, path: &str, query: &str, body: &Value) -> Answer {
        let decode = |text: &str| {
            url::form_urlencoded::parse(format!("it={text}").as_bytes())
                .next()
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default()
        };
        let parts: Vec<String> = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(decode)
            .collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        // The one word a read has beside its path: the branch or commit, or a person's name.
        let asked = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| matches!(key.as_ref(), "ref" | "username"))
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
        let mut kept = self.kept.lock();
        match self.kind {
            CodeRepositoryType::GitHub => kept.on_github(method, &parts, &asked, body),
            CodeRepositoryType::GitLab => kept.on_gitlab(method, &parts, &asked, body),
            _ => kept.on_forgejo(method, &parts, &asked, body),
        }
    }

    /// Somebody else's commit of one file; to a branch that is not there, its first.
    pub(crate) fn push(&self, branch: &str, path: &str, content: &str) {
        let push = (branch.to_string(), path.to_string(), content.to_string());
        self.kept.lock().push(push);
    }

    /// Makes a branch at the default one's head.
    pub(crate) fn branch(&self, name: &str) {
        self.kept.lock().make_branch(name, "main");
    }

    /// Has somebody else push this once the next file was read.
    pub(crate) fn push_after_next_read(&self, branch: &str, path: &str, content: &str) {
        let push = (branch.to_string(), path.to_string(), content.to_string());
        self.kept.lock().after_next_read = Some(push);
    }

    /// Has somebody else push this just before the next commit is taken.
    pub(crate) fn push_before_next_commit(&self, branch: &str, path: &str, content: &str) {
        let push = (branch.to_string(), path.to_string(), content.to_string());
        self.kept.lock().before_next_commit = Some(push);
    }

    pub(crate) fn protect(&self, branch: &str) {
        self.kept.lock().protected.insert(branch.to_string());
    }

    /// Has the reads of this file fail from here on.
    pub(crate) fn fail_reads_of(&self, path: &str) {
        self.kept.lock().unreadable.insert(path.to_string());
    }

    /// Has the next branch asked for be there already.
    pub(crate) fn take_next_branch_name(&self) {
        self.kept.lock().names_taken = 1;
    }

    /// Names no default branch.
    pub(crate) fn forget_default_branch(&self) {
        self.kept.lock().default_branch.clear();
    }

    /// A file's text on a branch.
    pub(crate) fn text(&self, branch: &str, path: &str) -> Option<String> {
        self.kept
            .lock()
            .file_at(branch, path)
            .map(|file| file.content.clone())
    }

    /// The id of a branch's last commit.
    pub(crate) fn head(&self, branch: &str) -> Option<String> {
        self.kept.lock().branches.get(branch).cloned()
    }

    /// The message of a branch's last commit.
    pub(crate) fn last_message(&self, branch: &str) -> Option<String> {
        let kept = self.kept.lock();
        let commit = kept.commits.get(kept.branches.get(branch)?)?;
        Some(commit.message.clone())
    }

    pub(crate) fn branches(&self) -> Vec<String> {
        self.kept.lock().branches.keys().cloned().collect()
    }

    pub(crate) fn pull_requests(&self) -> Vec<OpenedHere> {
        self.kept.lock().pull_requests.clone()
    }

    /// Serves GitHub's API on this machine: the App that asks it.
    async fn serve(self: &Arc<Self>) -> Result<GitHubApp, Failure> {
        async fn answer(
            State(host): State<Arc<CodeHost>>,
            method: Method,
            uri: Uri,
            body: Bytes,
        ) -> Response {
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let query = uri.query().unwrap_or_default();
            let (status, answer) = host.answer(method.as_str(), uri.path(), query, &body);
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT);
            (status, Json(answer)).into_response()
        }
        let router = Router::new().fallback(answer).with_state(Arc::clone(self));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "could not make an RSA key")?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(der.as_ref())
        );
        Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
    }
}

/// The three hosts a server reaches in the tests.
#[derive(Debug, Clone)]
pub(crate) struct Hosts([Arc<CodeHost>; 3]);

/// GitLab and Forgejo, each at its own address.
#[async_trait]
impl CodeHostTransport for Hosts {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let method = match request.method {
            CodeHostHttpMethod::Get => "GET",
            CodeHostHttpMethod::Post => "POST",
            CodeHostHttpMethod::Put => "PUT",
            CodeHostHttpMethod::Patch => "PATCH",
            CodeHostHttpMethod::Delete => "DELETE",
        };
        let body = request
            .body
            .as_deref()
            .and_then(|body| serde_json::from_str(body).ok())
            .unwrap_or(Value::Null);
        let (url, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
        let (status, answer) = match url.split_once("/api/v4").or(url.split_once("/api/v1")) {
            Some(("https://gitlab.example.com", path)) => {
                self.0[1].answer(method, path, query, &body)
            }
            Some(("https://forgejo.example.com", path)) => {
                self.0[2].answer(method, path, query, &body)
            }
            _ => not_found(),
        };
        Ok(CodeHostHttpResponse::new(
            status,
            answer.to_string(),
            BTreeMap::new(),
        ))
    }
}

impl Hosts {
    /// The host of this kind.
    pub(crate) fn on(&self, kind: CodeRepositoryType) -> &CodeHost {
        match kind {
            CodeRepositoryType::GitHub => &self.0[0],
            CodeRepositoryType::GitLab => &self.0[1],
            _ => &self.0[2],
        }
    }

    /// Has this process read and write the code of the repositories on these hosts, as a server
    /// does from its start on.
    pub(crate) async fn install(pool: &PgPool, service: &Arc<PgService>) -> Result<Self, Failure> {
        let hosts = Self(HOSTS.map(CodeHost::of));
        let app = Arc::new(hosts.0[0].serve().await?);
        let connections = CodeHosts::new(Arc::clone(service), Arc::new(hosts.clone()));
        let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(service)));
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
        let code = CodeTaskApiState::new(
            Arc::new(InMemoryAuthResolver::new("code-host-tests")),
            Arc::clone(service),
            pool.clone(),
            store.clone(),
            store,
            usage,
            billing,
        )
        .with_github_app(Arc::clone(&app))
        .with_code_hosts(connections.clone());
        install_code_changes(&code);
        let readers = RepositoryReaders::new(Arc::clone(service))
            .with_github_app(app)
            .with_code_hosts(connections);
        install_repository_readers(Arc::new(readers));
        Ok(hosts)
    }
}

/// Connects the repository of the host `kind` to `project`: its id.
pub(crate) async fn connect(
    pool: &PgPool,
    project: Uuid,
    kind: CodeRepositoryType,
) -> Result<Uuid, Failure> {
    if kind == CodeRepositoryType::GitHub {
        sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = $2 WHERE "_id" = $1"#)
            .bind(project)
            .bind(INSTALLATION)
            .execute(pool)
            .await?;
        return repository(pool, project, kind, None, Some(INSTALLATION)).await;
    }
    let connection = Uuid::new_v4();
    let host = kind.as_str().to_lowercase();
    let token = json!({ "token": format!("{host}-token-of-the-tests") }).to_string();
    let row = Map::from_iter([
        ("_id".to_string(), json!(connection)),
        ("projectId".to_string(), json!(project)),
        ("provider".to_string(), json!(kind.as_str())),
        (
            "hostUrl".to_string(),
            json!(format!("https://{host}.example.com")),
        ),
        ("credentials".to_string(), json!(token)),
        ("isReachableFromServer".to_string(), json!(true)),
    ]);
    // Its token is kept encrypted, as the service keeps it.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?;
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    repository(pool, project, kind, Some(connection), None).await
}

/// A repository `acme/shop` of `project` on this kind of host: its id.
pub(crate) async fn repository(
    pool: &PgPool,
    project: Uuid,
    kind: CodeRepositoryType,
    connection: Option<Uuid>,
    installation: Option<&str>,
) -> Result<Uuid, Failure> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName",
               "gitLabProjectId", "codeRepositoryConnectionId", "gitHubAppInstallationId")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'main', $8, $9, $10)"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("Shop on {}", kind.as_str()))
    .bind(id.simple().to_string())
    .bind(OWNER)
    .bind(NAME)
    .bind(kind.as_str())
    .bind((kind == CodeRepositoryType::GitLab).then_some("42"))
    .bind(connection)
    .bind(installation)
    .execute(pool)
    .await?;
    Ok(id)
}
