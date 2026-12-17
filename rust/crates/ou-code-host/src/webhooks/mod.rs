//! GitLab's, Forgejo's and Gitea's webhooks, read into one shape whichever server sent them
//! (Node's `CodeHostWebhookTypes`, `GitLabWebhookParser` and `ForgejoWebhookParser`): a
//! comment, a pull (or merge) request that changed, or a pipeline that ran. Pure: no
//! network, no database. Whoever calls them has verified the delivery, and nothing it holds
//! is trusted to be the type the server's docs say.

pub mod forgejo;
pub mod gitlab;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use crate::github::command::GitHubCommandSurface;
use crate::hosts::types::{positive_integer, read_string};

/// The repository a delivery says it is about (`CodeHostWebhookRepositoryRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookRepository {
    /// The server's id for it: GitLab's project id, Forgejo's or Gitea's repository id.
    pub external_id: Option<String>,
    /// Its owner, or a GitLab group's full path (`acme/backend`).
    pub organization_name: String,
    /// Its own name.
    pub repository_name: String,
    /// Its page.
    pub web_url: Option<String>,
}

/// Who did something on the server (`CodeHostWebhookActor`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebhookActor {
    /// The server's id for them, which GitLab's member API is asked by.
    pub id: Option<String>,
    /// Their username; empty when the server named nobody.
    pub login: String,
    /// Whether they are a bot: the server says so, or their username does.
    pub is_bot: bool,
}

/// A comment on an issue or a pull request (`CodeHostCommentWebhookEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentEvent {
    /// Who wrote it.
    pub sender: WebhookActor,
    /// What became of it.
    pub action: CommentAction,
    /// Where it was written.
    pub surface: GitHubCommandSurface,
    /// The issue's or pull request's number.
    pub conversation_number: i64,
    /// Its page.
    pub conversation_url: Option<String>,
    /// Its title.
    pub conversation_title: Option<String>,
    /// The server's id for the comment.
    pub comment_id: Option<i64>,
    /// What it says.
    pub body: String,
    /// What it said before it was edited, so an edit of a comment that already asked asks
    /// nothing again.
    pub body_before_edit: Option<String>,
    /// Whether the server wrote it itself (GitLab's system notes).
    pub is_system_note: bool,
}

/// What became of a comment (`CodeHostCommentAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentAction {
    /// It was written.
    Created,
    /// It was edited.
    Edited,
    /// It was deleted.
    Deleted,
    /// Anything else.
    Other,
}

/// A pull (or merge) request that changed (`CodeHostPullRequestWebhookEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestEvent {
    /// Who changed it.
    pub sender: WebhookActor,
    /// Who opened it.
    pub author: WebhookActor,
    /// What happened to it.
    pub action: PullRequestAction,
    /// Its number (GitLab's `iid`).
    pub number: i64,
    /// Its title.
    pub title: String,
    /// Its page.
    pub html_url: Option<String>,
    /// Whether it is open.
    pub is_open: bool,
    /// Whether it is merged.
    pub is_merged: bool,
    /// Whether it is a draft.
    pub is_draft: bool,
    /// Whether its branch is in another repository, or is no branch at all.
    pub is_from_fork: bool,
    /// Its head commit.
    pub head_sha: String,
    /// Its branch.
    pub head_ref_name: String,
    /// The branch it is to be merged into.
    pub base_ref_name: String,
    /// The commit it merged as.
    pub merge_commit_sha: Option<String>,
    /// When it merged.
    pub merged_at: Option<DateTime<Utc>>,
    /// Whom a review was asked of.
    pub requested_reviewer_login: Option<String>,
}

/// What happened to a pull request (`CodeHostPullRequestAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestAction {
    /// It was opened.
    Opened,
    /// It was opened again.
    Reopened,
    /// New commits were pushed to it.
    Synchronize,
    /// It is a draft no more.
    ReadyForReview,
    /// It was closed unmerged.
    Closed,
    /// It was merged.
    Merged,
    /// A review was asked of someone.
    ReviewRequested,
    /// Anything else.
    Other,
}

/// A pipeline that ran (`CodeHostPipelineWebhookEvent`): GitLab's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineEvent {
    /// The branch it ran on.
    pub reference: String,
    /// The commit it ran on.
    pub head_sha: String,
    /// Its status, in lower case.
    pub status: String,
    /// The merge request it ran for, when it ran for one.
    pub pull_request_number: Option<i64>,
}

/// What a delivery says (`CodeHostWebhookEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeHostEvent {
    /// A comment.
    Comment(Box<CommentEvent>),
    /// A pull request that changed.
    PullRequest(Box<PullRequestEvent>),
    /// A pipeline that ran.
    Pipeline(PipelineEvent),
    /// Nothing OneUptime reads, and why.
    Unsupported(&'static str),
}

/// `value`'s object, if it is one.
fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// The text under `key` of `object`, or `""`.
fn text(object: Option<&Map<String, Value>>, key: &str) -> String {
    read_string(object.and_then(|object| object.get(key)))
}

/// The text under `key` of `object`, when it says something.
fn said(object: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    Some(text(object, key)).filter(|text| !text.is_empty())
}

/// The whole number above zero under `key` of `object`.
fn number(object: Option<&Map<String, Value>>, key: &str) -> Option<i64> {
    positive_integer(object.and_then(|object| object.get(key)))
}

/// Whether a username is a bot's (`isCodeHostBotLogin`): GitHub-style `[bot]`, the `-bot` and
/// `_bot` people name one with, and the users GitLab makes for a project's or group's access
/// tokens (`project_12_bot_ab12`).
pub fn is_code_host_bot_login(login: &str) -> bool {
    let name = login.trim().to_lowercase();
    if ["[bot]", "-bot", "_bot"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return true;
    }
    ["project_", "group_"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.split_once('_'))
            .is_some_and(|(id, rest)| {
                !id.is_empty()
                    && id.bytes().all(|byte| byte.is_ascii_digit())
                    && rest.starts_with("bot")
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_is_told_by_its_username() {
        for login in [
            "renovate[bot]",
            "Release-Bot",
            "ci_bot",
            "project_12_bot_ab12cd",
            "group_7_bot",
        ] {
            assert!(is_code_host_bot_login(login), "{login}");
        }
        for login in ["", "octo", "robot", "project_x_bot_1", "project_12_team"] {
            assert!(!is_code_host_bot_login(login), "{login}");
        }
    }
}
