//! One recorded change, and what it shipped (`get_change_details`, Node's `GetChangeDetailsTool`
//! in `Common/Server/Utils/AI/Toolbox/ChangeTools.ts`): its time, kind, service, version before
//! and after, commit, environment and where it was recorded from - and, when it names a commit
//! in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea, the commits since
//! the service's previous deploy (or that commit and the pull or merge requests it came from),
//! with their authors, and the files they touched (`ou_ai::change_code`).
//!
//! Every read is the caller's own: the change and its service as the caller may read them, the
//! repository only among those they may read. A change its repository cannot be found or read
//! for is still described, with why its commits are not.

use chrono::{DateTime, Utc};
use ou_ai::change_code::{
    is_previous_deploy_of, ChangeCode, ChangeCodeFields, ChangeCodeLookup, CodeHostCommitFile,
    CodeHostCommitSummary, CodeRepositoryType, OpenedChangeRepository,
};
use ou_ai::setup_actions::words::{text as said, PluralTemplate, Sentence};
use ou_sandbox::js::utf16::utf16_slice;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::args::{iso, Args};
use super::changes::{describe_source, service_names, short_commit, ChangeFacts};
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{moment, plain, text, wire_date, Page, Reader};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::counted;
use super::ToolOutput;

/// How many of the service's earlier changes are searched for its previous commit
/// (`PREVIOUS_CHANGES_SEARCHED`).
const PREVIOUS_CHANGES_SEARCHED: u32 = 20;

/// The most of a change's title its citation keeps, in UTF-16 units.
const MAX_CITED_TITLE_LENGTH: usize = 120;

const COMMITS: PluralTemplate = PluralTemplate {
    one: "{{count}} commit",
    other: "{{count}} commits",
};

/// What a change is read with.
const CHANGE_COLUMNS: [&str; 7] = [
    "_id",
    "time",
    "eventType",
    "title",
    "description",
    "primaryEntityId",
    "attributes",
];

/// Whether `text` is a record's id (`ObjectID.isValidUUID`).
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A note among the rows: why something is not listed.
fn note(text: impl Into<String>) -> Row {
    vec![("kind", json!("note")), ("text", json!(text.into()))]
}

/// `describeChangeRow`: the change itself, as one row.
fn change_row(
    change: &Map<String, Value>,
    at: DateTime<Utc>,
    facts: &ChangeFacts<'_>,
    service_name: Option<&str>,
) -> Row {
    let mut row: Row = vec![
        ("kind", json!("change")),
        ("at", json!(iso(at))),
        (
            "type",
            json!(text(change, "eventType").unwrap_or_else(|| "change".to_owned())),
        ),
        ("title", json!(text(change, "title").unwrap_or_default())),
    ];
    let mut add = |key: &'static str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            row.push((key, json!(value)));
        }
    };
    add("service", service_name.map(ToString::to_string));
    add("version", facts.version());
    add("previousVersion", facts.previous_version());
    // Short, as people read it - and a full SHA reads to the serializer like a secret.
    add(
        "commit",
        facts
            .commit()
            .map(|commit| short_commit(&commit).to_string()),
    );
    add("branch", facts.branch());
    add("pullRequest", facts.pull_request());
    add("repository", facts.repository_url());
    add("environment", facts.environment());
    add("deployment", facts.one("k8s.deployment.name"));
    add("namespace", facts.one("k8s.namespace.name"));
    add("replicaSet", facts.one("k8s.replicaset.name"));
    add(
        "previousReplicaSet",
        facts.one("oneuptime.change.previous_replicaset"),
    );
    add("command", facts.one("oneuptime.command"));
    add("status", facts.one("oneuptime.change.status"));
    add(
        "recordedFrom",
        facts
            .one("oneuptime.change.source")
            .map(|source| describe_source(&source).to_string()),
    );
    add("description", text(change, "description"));
    row
}

/// A commit, as a row: GitLab's merge requests are "!12", everyone else's pull requests "#12".
fn commit_row(commit: &CodeHostCommitSummary, is_gitlab: bool) -> Row {
    let author = commit
        .author_login
        .clone()
        .filter(|login| !login.is_empty())
        .unwrap_or_else(|| commit.author_name.clone());
    let mut row: Row = vec![
        ("kind", json!("commit")),
        ("sha", json!(short_commit(&commit.sha))),
        ("author", json!(author)),
        ("message", json!(commit.message)),
    ];
    if !commit.pull_request_numbers.is_empty() {
        let mark = if is_gitlab { "!" } else { "#" };
        let numbers: Vec<String> = commit
            .pull_request_numbers
            .iter()
            .map(|number| format!("{mark}{number}"))
            .collect();
        let key = if is_gitlab {
            "mergeRequests"
        } else {
            "pullRequests"
        };
        row.push((key, json!(numbers.join(", "))));
    }
    row
}

/// A file, with its lines counted where the host counts them: Forgejo and Gitea say which files
/// changed and how, not by how many lines.
fn file_row(file: &CodeHostCommitFile) -> Row {
    let mut row: Row = vec![
        ("kind", json!("file")),
        ("path", json!(file.path)),
        ("status", json!(file.status)),
    ];
    if let (Some(additions), Some(deletions)) = (file.additions, file.deletions) {
        row.push(("changes", json!(format!("+{additions} -{deletions}"))));
    }
    row
}

/// `describeCodeRows`: what the code lookup found, as rows - the range, its commits and files;
/// or the one commit, the pull or merge requests it came from, and its files.
fn code_rows(code: &ChangeCode) -> Vec<Row> {
    let mut rows = Vec::new();
    let repository = format!("{}/{}", code.repository.owner, code.repository.name);
    let is_gitlab = code.repository.provider == CodeRepositoryType::GitLab;

    if let Some(range) = &code.range {
        let from = code
            .base_commit_sha
            .as_deref()
            .map(|base| short_commit(base).to_string())
            .unwrap_or_default();
        let note = if range.status == "behind" {
            Some(format!(
                "this commit is older than the previous deploy's ({from}): the change rolled back"
            ))
        } else if range.is_truncated {
            Some("more commits or files than listed".to_string())
        } else {
            None
        };
        let mut row: Row = vec![
            ("kind", json!("range")),
            ("repository", json!(repository)),
            ("from", json!(from)),
            ("commits", json!(range.total_commits)),
            ("status", json!(range.status)),
        ];
        if let Some(note) = note {
            row.push(("note", json!(note)));
        }
        rows.push(row);
        rows.extend(
            range
                .commits
                .iter()
                .map(|commit| commit_row(commit, is_gitlab)),
        );
        rows.extend(range.files.iter().map(file_row));
        return rows;
    }

    if let Some(commit) = &code.commit {
        let note = match &code.uncompared_base_commit_sha {
            Some(base) => format!(
                "the previous deploy's commit ({}) could not be compared with this one, so only this commit is listed",
                short_commit(base)
            ),
            None => "no earlier deploy of this service names a commit, so only this commit is listed"
                .to_string(),
        };
        rows.push(vec![
            ("kind", json!("range")),
            ("repository", json!(repository)),
            ("commits", json!(1)),
            ("note", json!(note)),
        ]);
        rows.push(commit_row(commit, is_gitlab));
    }
    for pull_request in &code.pull_requests {
        rows.push(vec![
            (
                "kind",
                json!(if is_gitlab {
                    "merge_request"
                } else {
                    "pull_request"
                }),
            ),
            ("number", json!(pull_request.number)),
            ("title", json!(pull_request.title)),
            (
                "author",
                json!(pull_request.author_login.clone().unwrap_or_default()),
            ),
            (
                "mergedAt",
                json!(pull_request.merged_at.clone().unwrap_or_default()),
            ),
            ("url", json!(pull_request.url)),
        ]);
    }
    rows.extend(code.files.iter().map(file_row));
    rows
}

/// What a change's attributes say of the code it shipped.
fn code_fields(facts: &ChangeFacts<'_>) -> ChangeCodeFields {
    ChangeCodeFields {
        commit_sha: facts.commit(),
        repository_url: facts.repository_url(),
        environment: facts.environment(),
    }
}

/// `findPreviousCommit`: the commit of the deploy before this one, of the same service - the
/// base a compare starts from - searched among the service's earlier changes, as the caller may
/// read them.
async fn previous_commit(
    read: Reader<'_>,
    service_id: &str,
    before: DateTime<Utc>,
    current: &ChangeCodeFields,
) -> Result<Option<String>, ToolError> {
    let earlier = read
        .telemetry(
            "ChangeEventV1",
            json!({
                "primaryEntityId": service_id,
                "time": { "_type": "LessThan", "value": wire_date(before) },
            }),
            &["_id", "time", "attributes"],
            json!({ "time": "DESC" }),
            Page::first(PREVIOUS_CHANGES_SEARCHED),
        )
        .await?;
    let nothing = Map::new();
    Ok(earlier.iter().find_map(|change| {
        let attributes = plain(change, "attributes")
            .and_then(Value::as_object)
            .unwrap_or(&nothing);
        let fields = code_fields(&ChangeFacts(attributes));
        is_previous_deploy_of(current, &fields)
            .then_some(fields.commit_sha)
            .flatten()
    }))
}

/// What the change's commit shipped (`readChangeCode`), or why that cannot be said.
enum CodeRead {
    Code(Box<ChangeCode>),
    Note(String),
}

async fn read_change_code(
    read: Reader<'_>,
    fields: &ChangeCodeFields,
    at: DateTime<Utc>,
    service_id: Option<&str>,
    service_name: Option<&str>,
) -> Result<CodeRead, ToolError> {
    let commits = read
        .code_commits
        .ok_or_else(|| ToolError::bad_data("This server reads no repository's commits."))?;
    let project_id = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))?;
    let lookup = ChangeCodeLookup {
        // The one that can read what a connection signs in with.
        db: commits.db().as_ref(),
        commits,
        project_id,
        props: &read.caller.props,
    };
    let reader = match lookup.open(fields, service_name).await? {
        OpenedChangeRepository::Note(note) => return Ok(CodeRead::Note(note)),
        OpenedChangeRepository::Opened(reader) => reader,
    };
    let base = match service_id {
        Some(service_id) => previous_commit(read, service_id, at, fields).await?,
        None => None,
    };
    let head = fields.commit_sha.as_deref().unwrap_or_default();
    Ok(match reader.read(base.as_deref(), head).await {
        Ok(code) => CodeRead::Code(Box::new(code)),
        Err(note) => CodeRead::Note(note),
    })
}

/// `get_change_details`.
pub(super) async fn get_change_details(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let change_id = args
        .string("changeId")
        .filter(|id| is_uuid(id))
        .ok_or_else(|| {
            ToolError::bad_data("changeId must be the id of a change, as recent_changes lists it.")
        })?;
    let found = read
        .telemetry(
            "ChangeEventV1",
            json!({ "_id": change_id }),
            &CHANGE_COLUMNS,
            json!({}),
            Page::first(1),
        )
        .await?;
    let Some((change, at)) = found.into_iter().find_map(|change| {
        let at = plain(&change, "time").and_then(moment)?;
        Some((change, at))
    }) else {
        let nothing = Serialized {
            text: format!("No change with id {change_id} was found that you may read."),
            row_count: 0,
            redaction_count: 0,
            is_truncated: false,
        };
        let label = Sentence::of("Change {{id}} (not found)", vec![("id", said(change_id))]);
        return Ok(ToolOutput::of(nothing, label, None));
    };

    let nothing = Map::new();
    let attributes = plain(&change, "attributes")
        .and_then(Value::as_object)
        .unwrap_or(&nothing);
    let facts = ChangeFacts(attributes);
    let service_id = text(&change, "primaryEntityId");
    let service_name = match &service_id {
        Some(id) => service_names(read, std::slice::from_ref(&change))
            .await
            .get(&id.to_lowercase())
            .cloned(),
        None => None,
    };

    let mut rows: Vec<Row> = vec![change_row(&change, at, &facts, service_name.as_deref())];
    let mut commit_count = 0;
    let fields = code_fields(&facts);
    if fields.commit_sha.is_some() {
        match read_change_code(
            read,
            &fields,
            at,
            service_id.as_deref(),
            service_name.as_deref(),
        )
        .await
        {
            Ok(CodeRead::Note(text)) => rows.push(note(text)),
            Ok(CodeRead::Code(code)) => {
                let code_rows = code_rows(&code);
                commit_count = code_rows
                    .iter()
                    .filter(|row| row.first().is_some_and(|(_, kind)| kind == "commit"))
                    .count();
                rows.extend(code_rows);
            }
            Err(error) => {
                tracing::debug!(error = %error.message, "get_change_details: commits not read");
                rows.push(note("The commits this change shipped could not be read."));
            }
        }
    } else if text(&change, "eventType").as_deref() == Some("deployment") {
        rows.push(note(
            "This change names no commit, so what it shipped is not known. A pipeline can send one as `commit` (or the vcs.ref.head.revision attribute), and a service as its vcs.ref.head.revision resource attribute.",
        ));
    }

    let result = serialize_rows(&rows, HIDE_ALL);
    let title = text(&change, "title").unwrap_or_else(|| change_id.to_string());
    let title = utf16_slice(&title, 0, MAX_CITED_TITLE_LENGTH);
    let title = ("title", said(&title));
    let label = match commit_count {
        0 => Sentence::of("Change {{title}}", vec![title]),
        count => Sentence::of(
            "Change {{title}} ({{commits}})",
            vec![title, ("commits", counted(COMMITS, count))],
        ),
    };
    let target =
        service_id.map(|service| CitationTarget::page("ServiceView").with("serviceId", service));
    Ok(ToolOutput::of(result, label, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::change_code::{ChangeRepository, CodeHostCommitRange, CodeHostPullRequestSummary};

    fn commit(sha: &str, numbers: Vec<u64>) -> CodeHostCommitSummary {
        CodeHostCommitSummary {
            sha: sha.to_string(),
            message: "Fix the discount".to_string(),
            author_name: "Ada Lovelace".to_string(),
            author_login: Some("ada".to_string()),
            date: None,
            pull_request_numbers: numbers,
        }
    }

    fn file(path: &str, lines: Option<(u64, u64)>) -> CodeHostCommitFile {
        CodeHostCommitFile {
            path: path.to_string(),
            status: "modified".to_string(),
            additions: lines.map(|(added, _)| added),
            deletions: lines.map(|(_, removed)| removed),
        }
    }

    fn code(provider: CodeRepositoryType) -> ChangeCode {
        ChangeCode {
            repository: ChangeRepository {
                owner: "acme".to_string(),
                name: "api".to_string(),
                provider,
            },
            base_commit_sha: None,
            uncompared_base_commit_sha: None,
            range: None,
            commit: None,
            files: Vec::new(),
            pull_requests: Vec::new(),
        }
    }

    fn as_json(rows: &[Row]) -> Vec<Value> {
        rows.iter()
            .map(|row| {
                Value::Object(
                    row.iter()
                        .map(|(key, value)| ((*key).to_string(), value.clone()))
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_range_lists_its_commits_and_files() {
        let mut shipped = code(CodeRepositoryType::GitHub);
        shipped.base_commit_sha = Some("0123456789abcdef0123456789abcdef01234567".to_string());
        shipped.range = Some(CodeHostCommitRange {
            status: "ahead".to_string(),
            total_commits: 2,
            commits: vec![commit(
                "abcdef0123456789abcdef0123456789abcdef01",
                vec![12, 13],
            )],
            files: vec![file("src/discount.ts", Some((3, 1))), file("README", None)],
            is_truncated: true,
        });
        assert_eq!(
            as_json(&code_rows(&shipped)),
            vec![
                json!({ "kind": "range", "repository": "acme/api", "from": "0123456", "commits": 2, "status": "ahead", "note": "more commits or files than listed" }),
                json!({ "kind": "commit", "sha": "abcdef0", "author": "ada", "message": "Fix the discount", "pullRequests": "#12, #13" }),
                json!({ "kind": "file", "path": "src/discount.ts", "status": "modified", "changes": "+3 -1" }),
                json!({ "kind": "file", "path": "README", "status": "modified" }),
            ]
        );
        // Older than the previous deploy's: a rollback.
        if let Some(range) = shipped.range.as_mut() {
            range.status = "behind".to_string();
        }
        assert_eq!(
            as_json(&code_rows(&shipped))[0]["note"],
            json!(
                "this commit is older than the previous deploy's (0123456): the change rolled back"
            )
        );
    }

    #[test]
    fn one_commit_lists_its_merge_requests_on_gitlab() {
        let mut shipped = code(CodeRepositoryType::GitLab);
        shipped.uncompared_base_commit_sha =
            Some("0123456789abcdef0123456789abcdef01234567".to_string());
        shipped.commit = Some(CodeHostCommitSummary {
            author_login: None,
            ..commit("abcdef0123456789abcdef0123456789abcdef01", vec![4])
        });
        shipped.pull_requests = vec![CodeHostPullRequestSummary {
            number: 4,
            title: "Discounts".to_string(),
            author_login: None,
            merged_at: None,
            url: "https://gitlab.example.com/acme/api/-/merge_requests/4".to_string(),
        }];
        shipped.files = vec![file("a.rb", None)];
        assert_eq!(
            as_json(&code_rows(&shipped)),
            vec![
                json!({ "kind": "range", "repository": "acme/api", "commits": 1, "note": "the previous deploy's commit (0123456) could not be compared with this one, so only this commit is listed" }),
                json!({ "kind": "commit", "sha": "abcdef0", "author": "Ada Lovelace", "message": "Fix the discount", "mergeRequests": "!4" }),
                json!({ "kind": "merge_request", "number": 4, "title": "Discounts", "author": "", "mergedAt": "", "url": "https://gitlab.example.com/acme/api/-/merge_requests/4" }),
                json!({ "kind": "file", "path": "a.rb", "status": "modified" }),
            ]
        );
        shipped.uncompared_base_commit_sha = None;
        assert_eq!(
            as_json(&code_rows(&shipped))[0]["note"],
            json!(
                "no earlier deploy of this service names a commit, so only this commit is listed"
            )
        );
    }

    #[test]
    fn the_change_row_says_what_the_change_says_of_itself() {
        let change = Map::from_iter([
            ("eventType".to_string(), json!("deployment")),
            ("title".to_string(), json!("Deploy api 2.3.1")),
            ("description".to_string(), json!("Release notes")),
        ]);
        let attributes = Map::from_iter([
            ("service.version".to_string(), json!("2.3.1")),
            (
                "oneuptime.change.previous_version".to_string(),
                json!("2.3.0"),
            ),
            (
                "vcs.ref.head.revision".to_string(),
                json!("abcdef0123456789abcdef0123456789abcdef01"),
            ),
            (
                "vcs.repository.url.full".to_string(),
                json!("https://github.com/acme/api"),
            ),
            (
                "deployment.environment.name".to_string(),
                json!("production"),
            ),
            ("k8s.deployment.name".to_string(), json!("api")),
            ("k8s.namespace.name".to_string(), json!("shop")),
            ("oneuptime.change.source".to_string(), json!("api")),
        ]);
        let at = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(
            as_json(&[change_row(
                &change,
                at,
                &ChangeFacts(&attributes),
                Some("api")
            )]),
            vec![json!({
                "kind": "change",
                "at": "2026-12-18T10:00:00.000Z",
                "type": "deployment",
                "title": "Deploy api 2.3.1",
                "service": "api",
                "version": "2.3.1",
                "previousVersion": "2.3.0",
                "commit": "abcdef0",
                "repository": "https://github.com/acme/api",
                "environment": "production",
                "deployment": "api",
                "namespace": "shop",
                "recordedFrom": "the change-events API",
                "description": "Release notes",
            })]
        );
    }

    #[test]
    fn a_change_is_named_by_its_id() {
        assert!(is_uuid("0f8fad5b-d9cb-469f-a165-70867728950e"));
        assert!(is_uuid("0F8FAD5B-D9CB-469F-A165-70867728950E"));
        assert!(!is_uuid("0f8fad5bd9cb469fa16570867728950e"));
        assert!(!is_uuid("change-1"));
    }
}
