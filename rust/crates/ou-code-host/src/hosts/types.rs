//! What a Git server's API answers, as every client of one hands it on - one shape,
//! whichever server it came from (Node's `CodeHostTypes`) - and how what it sends is read
//! (`CodeHostText`): nothing it sends is trusted to be the type its docs say.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::ci_status::CodeHostCiSummary;
use crate::pull_request_state::PullRequestState;

/// The account an access token acts as (`CodeHostAccount`, with its id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostAccount {
    /// The server's id for it.
    pub id: String,
    /// Its username.
    pub login: String,
    /// Its name, or its username where it has none.
    pub name: String,
}

/// A repository the token can reach (`CodeHostRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostRepository {
    /// The server's own id for it (GitLab's project id, Forgejo's repository id).
    pub id: String,
    /// Its own name: `checkout-api`.
    pub name: String,
    /// Its owner's path: `acme`, or a GitLab group's full path `acme/backend`.
    pub owner_path: String,
    /// `acme/checkout-api`.
    pub full_name: String,
    /// What it says it is.
    pub description: Option<String>,
    /// Its default branch.
    pub default_branch: String,
    /// Its page on the server.
    pub web_url: String,
    /// What git clones over HTTPS.
    pub clone_url: String,
    /// Whether only some may see it.
    pub is_private: bool,
    /// Whether the token may push to it: AI pushes its branch there. One it may only read
    /// is listed, but cannot be connected.
    pub can_push: bool,
}

/// One page of the repositories a token reaches (`CodeHostRepositoryPage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeHostRepositoryPage {
    /// The page's repositories.
    pub repositories: Vec<CodeHostRepository>,
    /// There are more, past this page.
    pub has_more: bool,
}

/// The most branch names one read answers.
pub const MAX_BRANCH_NAMES: usize = 100;

/// A repository's branch names (`CodeHostBranchNames`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeHostBranchNames {
    /// The names, in the server's order.
    pub names: Vec<String>,
    /// Whether they are every branch that matches: when not, a picker searches on the server
    /// rather than among them.
    pub is_complete: bool,
}

/// The paths of the files a Git server's tree lists: folders and submodules are none.
pub fn read_blob_paths(entries: &[Value]) -> impl Iterator<Item = String> + '_ {
    entries
        .iter()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("blob"))
        .filter_map(|entry| entry.get("path").and_then(Value::as_str))
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

/// A file's base64 contents as text, with the line breaks some servers wrap it in taken out
/// (`decodeBase64Text`): none for a binary file (a NUL byte), or what is not base64.
pub fn decode_base64_text(encoded: &str) -> Option<String> {
    use base64::Engine as _;
    let compact: String = encoded
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(compact)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (!text.contains('\0')).then_some(text)
}

/// What a server says about itself (`CodeHostServerInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeHostServerInfo {
    /// `Forgejo` or `Gitea`, when it says.
    pub product: Option<String>,
    /// Its version, when it says.
    pub version: Option<String>,
}

/// A pull (or merge) request a server opened, or found open (`CodeHostOpenedPullRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostOpenedPullRequest {
    /// The server's id for it.
    pub id: i64,
    /// Its number in the repository (GitLab's `iid`).
    pub number: i64,
    /// Its page.
    pub html_url: String,
    /// Its state.
    pub state: PullRequestState,
}

/// A pull (or merge) request's state, with its merge commit once merged, and the CI on it
/// where the server says it with the state (`CodeHostPullRequestState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostPullRequestStatus {
    /// Open, closed or merged.
    pub state: PullRequestState,
    /// The commit it landed as.
    pub merge_commit_sha: Option<String>,
    /// When it was merged.
    pub merged_at: Option<DateTime<Utc>>,
    /// The CI on its head.
    pub ci: Option<CodeHostCiSummary>,
}

/// A pull (or merge) request, as a command on it is carried out
/// (`CodeHostPullRequestDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostPullRequestDetails {
    /// Its number in the repository (GitLab's `iid`).
    pub number: i64,
    /// Its title.
    pub title: String,
    /// Whether it is open.
    pub is_open: bool,
    /// Whether it is merged.
    pub is_merged: bool,
    /// Whether it is a draft.
    pub is_draft: bool,
    /// Its page.
    pub html_url: String,
    /// Who opened it.
    pub author_login: String,
    /// The server's id for them.
    pub author_id: String,
    /// Its head commit.
    pub head_sha: String,
    /// Its branch.
    pub head_ref_name: String,
    /// The branch it is to be merged into.
    pub base_ref_name: String,
    /// Whether its branch is in another repository, or is no branch at all: nothing can be
    /// pushed to it.
    pub is_from_fork: bool,
}

/// A file a pull request changes (`CodeHostChangedFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostChangedFile {
    /// Its name.
    pub filename: String,
    /// The name it had before the pull request renamed it.
    pub previous_filename: Option<String>,
    /// `added`, `removed`, `modified` or `renamed`.
    pub status: String,
    /// Lines it adds.
    pub additions: u64,
    /// Lines it removes.
    pub deletions: u64,
    /// Its hunks, from the first `@@` on: none for a binary file, or one the server left out.
    pub patch: Option<String>,
}

/// The files a pull request changes, as far as they were asked for (`CodeHostChangedFiles`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeHostChangedFiles {
    /// The files.
    pub files: Vec<CodeHostChangedFile>,
    /// Whether it changes more.
    pub has_more: bool,
}

/// A comment as the server answers one it wrote (`CodeHostComment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostComment {
    /// The server's id for it.
    pub comment_id: i64,
    /// Its page.
    pub html_url: String,
}

/// A text the server sent, or `""` (`CodeHostText.readString`).
pub fn read_string(raw: Option<&Value>) -> String {
    raw.and_then(Value::as_str).unwrap_or_default().to_string()
}

/// An id the server sends as a number or a text, as a text - `""` for none
/// (`CodeHostText.readId`).
pub fn read_id(raw: Option<&Value>) -> String {
    match raw {
        Some(Value::String(text)) => text.clone(),
        Some(value @ Value::Number(_)) => safe_integer(js_number(Some(value)))
            .map(|id| id.to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// `Number(raw)`: a number, a text of one, a switch as 1 or 0, nothing as 0 - `None`
/// where JavaScript makes `NaN` of it.
pub fn js_number(raw: Option<&Value>) -> Option<f64> {
    match raw {
        None => None,
        Some(Value::Null) => Some(0.0),
        Some(Value::Bool(switch)) => Some(if *switch { 1.0 } else { 0.0 }),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let text = crate::js::trim(text);
            if text.is_empty() {
                Some(0.0)
            } else {
                text.parse::<f64>().ok().filter(|number| number.is_finite())
            }
        }
        Some(_) => None,
    }
}

/// The largest whole number JavaScript counts exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `number`, where `Number.isSafeInteger` takes it.
pub fn safe_integer(number: Option<f64>) -> Option<i64> {
    number
        .filter(|number| number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER)
        .map(|number| number as i64)
}

/// A whole number above zero the server sent (`Number.isSafeInteger(n) && n > 0`).
pub fn positive_integer(raw: Option<&Value>) -> Option<i64> {
    safe_integer(js_number(raw)).filter(|number| *number > 0)
}

/// A full or abbreviated commit SHA: 7 to 64 hexadecimal characters
/// (`CodeHostText.isCommitSha`).
pub fn is_commit_sha(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A moment the server wrote, where it is one (`Date.parse`).
pub fn read_moment(raw: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = read_string(raw);
    DateTime::parse_from_rfc3339(&text)
        .ok()
        .map(|moment| moment.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_a_server_sends_is_read_as_node_reads_it() {
        assert_eq!(read_string(Some(&json!("x"))), "x");
        assert_eq!(read_string(Some(&json!(1))), "");
        assert_eq!(read_id(Some(&json!(42))), "42");
        assert_eq!(read_id(Some(&json!("abc"))), "abc");
        assert_eq!(read_id(Some(&json!(1.5))), "");
        assert_eq!(read_id(Some(&json!(9_007_199_254_740_993u64))), "");
        assert_eq!(read_id(None), "");
        assert_eq!(positive_integer(Some(&json!("12"))), Some(12));
        assert_eq!(positive_integer(Some(&json!(0))), None);
        assert_eq!(positive_integer(Some(&json!(null))), None);
        assert_eq!(positive_integer(Some(&json!("x"))), None);
        assert!(is_commit_sha("abc1234"));
        assert!(!is_commit_sha("abc123"));
        assert!(!is_commit_sha("ghijklm"));
        assert_eq!(
            read_moment(Some(&json!("2026-01-02T03:04:05.000Z"))).map(|at| at.to_rfc3339()),
            Some("2026-01-02T03:04:05+00:00".to_string())
        );
        assert_eq!(read_moment(Some(&json!("yesterday"))), None);
    }
}
