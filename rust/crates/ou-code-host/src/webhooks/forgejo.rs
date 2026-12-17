//! Forgejo's and Gitea's webhooks (Node's `ForgejoWebhookParser`): `issue_comment` (on issues
//! and pull requests), `pull_request_comment` and `pull_request`, which both servers send
//! alike.

use serde_json::{Map, Value};

use super::{
    is_code_host_bot_login, number, object, said, text, CodeHostEvent, CommentAction, CommentEvent,
    PullRequestAction, PullRequestEvent, WebhookActor, WebhookRepository,
};
use crate::github::command::GitHubCommandSurface;
use crate::hosts::forgejo::{is_branch_head, is_work_in_progress};
use crate::hosts::types::{is_commit_sha, read_id, read_moment};

/// Who `user` is (`readActor`).
fn read_actor(user: Option<&Map<String, Value>>) -> Option<WebhookActor> {
    let login = said(user, "login").or_else(|| said(user, "username"))?;
    let is_bot = text(user, "type").eq_ignore_ascii_case("bot")
        || user.and_then(|user| user.get("is_bot")) == Some(&Value::Bool(true))
        || is_code_host_bot_login(&login);
    Some(WebhookActor {
        id: Some(read_id(user.and_then(|user| user.get("id")))).filter(|id| !id.is_empty()),
        login,
        is_bot,
    })
}

/// The repository a delivery is about (`extractRepository`).
pub fn repository(payload: &Value) -> Option<WebhookRepository> {
    let repository = object(payload.get("repository"));
    let full_name = text(repository, "full_name");
    let (organization_name, repository_name) = full_name
        .split_once('/')
        .filter(|(owner, name)| !owner.is_empty() && !name.is_empty())
        .map(|(owner, name)| (owner.to_string(), name.to_string()))
        .or_else(|| {
            let owner = object(repository.and_then(|repository| repository.get("owner")));
            Some((
                said(owner, "login").or_else(|| said(owner, "username"))?,
                said(repository, "name")?,
            ))
        })?;
    Some(WebhookRepository {
        external_id: Some(read_id(
            repository.and_then(|repository| repository.get("id")),
        ))
        .filter(|id| !id.is_empty()),
        organization_name,
        repository_name,
        web_url: said(repository, "html_url"),
    })
}

/// What a delivery of `event` says (`parse`).
pub fn parse(event: &str, payload: &Value) -> CodeHostEvent {
    match event.trim().to_lowercase().as_str() {
        "issue_comment" => read_comment(payload, false),
        "pull_request_comment" => read_comment(payload, true),
        "pull_request" => read_pull_request(payload),
        _ => CodeHostEvent::Unsupported("event-not-interactive"),
    }
}

/// A comment (`parseIssueComment`).
fn read_comment(payload: &Value, is_on_pull_request: bool) -> CodeHostEvent {
    let comment = object(payload.get("comment"));
    if comment.is_none() {
        return CodeHostEvent::Unsupported("missing-comment");
    }
    let author = object(comment.and_then(|comment| comment.get("user")));
    let Some(sender) = read_actor(object(payload.get("sender"))).or_else(|| read_actor(author))
    else {
        return CodeHostEvent::Unsupported("missing-sender");
    };
    let issue = object(payload.get("issue"));
    let pull_request = object(payload.get("pull_request"));
    let conversation = issue.or(pull_request);
    let Some(conversation_number) = number(conversation, "number") else {
        return CodeHostEvent::Unsupported("no-conversation-number");
    };
    let names_pull_request = issue
        .and_then(|issue| issue.get("pull_request"))
        .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)));
    let surface = if is_on_pull_request
        || payload.get("is_pull") == Some(&Value::Bool(true))
        || pull_request.is_some()
        || names_pull_request
    {
        GitHubCommandSurface::PullRequest
    } else {
        GitHubCommandSurface::Issue
    };
    let action = match text(payload.as_object(), "action").to_lowercase().as_str() {
        "created" => CommentAction::Created,
        "edited" => CommentAction::Edited,
        "deleted" => CommentAction::Deleted,
        _ => CommentAction::Other,
    };
    let body_before_edit = (action == CommentAction::Edited)
        .then(|| {
            payload
                .get("changes")
                .and_then(|changes| changes.get("body"))
                .and_then(|body| body.get("from"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .flatten();
    CodeHostEvent::Comment(Box::new(CommentEvent {
        sender,
        action,
        surface,
        conversation_number,
        conversation_url: said(conversation, "html_url").or_else(|| said(comment, "html_url")),
        conversation_title: said(conversation, "title"),
        comment_id: number(comment, "id"),
        body: text(comment, "body"),
        body_before_edit,
        is_system_note: false,
    }))
}

/// A pull request (`parsePullRequest`).
fn read_pull_request(payload: &Value) -> CodeHostEvent {
    let pull_request = object(payload.get("pull_request"));
    if pull_request.is_none() {
        return CodeHostEvent::Unsupported("missing-pull-request");
    }
    let Some(request_number) =
        number(pull_request, "number").or_else(|| number(payload.as_object(), "number"))
    else {
        return CodeHostEvent::Unsupported("no-pull-request-number");
    };
    let part = |key: &str| object(pull_request.and_then(|pull_request| pull_request.get(key)));
    let author = read_actor(part("user")).unwrap_or_default();
    let sender = read_actor(object(payload.get("sender"))).unwrap_or_else(|| author.clone());
    let is_merged = pull_request.and_then(|pull_request| pull_request.get("merged"))
        == Some(&Value::Bool(true));
    let action = match text(payload.as_object(), "action").to_lowercase().as_str() {
        "opened" => PullRequestAction::Opened,
        "reopened" => PullRequestAction::Reopened,
        "synchronized" | "synchronize" => PullRequestAction::Synchronize,
        "ready_for_review" => PullRequestAction::ReadyForReview,
        "closed" if is_merged => PullRequestAction::Merged,
        "closed" => PullRequestAction::Closed,
        "review_requested" => PullRequestAction::ReviewRequested,
        _ => PullRequestAction::Other,
    };
    let (head, base) = (part("head"), part("base"));
    let repository_id = |side: Option<&Map<String, Value>>| {
        Some(read_id(
            object(side.and_then(|side| side.get("repo")))
                .and_then(|repository| repository.get("id")),
        ))
        .filter(|id| !id.is_empty())
    };
    let head_ref_name = text(head, "ref");
    let is_from_fork = match (repository_id(head), repository_id(base)) {
        (Some(head), Some(base)) => head != base || !is_branch_head(&head_ref_name),
        _ => true,
    };
    let title = text(pull_request, "title");
    let is_draft = pull_request.and_then(|pull_request| pull_request.get("draft"))
        == Some(&Value::Bool(true))
        || is_work_in_progress(&title);
    let is_open = text(pull_request, "state").eq_ignore_ascii_case("open")
        && !is_merged
        && action != PullRequestAction::Closed;
    let reviewer = object(payload.get("requested_reviewer"));
    CodeHostEvent::PullRequest(Box::new(PullRequestEvent {
        sender,
        author,
        action,
        number: request_number,
        title,
        html_url: said(pull_request, "html_url"),
        is_open,
        is_merged,
        is_draft,
        is_from_fork,
        head_sha: text(head, "sha"),
        head_ref_name,
        base_ref_name: text(base, "ref"),
        merge_commit_sha: said(pull_request, "merge_commit_sha")
            .filter(|sha| is_merged && is_commit_sha(sha)),
        merged_at: is_merged
            .then(|| {
                read_moment(pull_request.and_then(|pull_request| pull_request.get("merged_at")))
            })
            .flatten(),
        requested_reviewer_login: said(reviewer, "login").or_else(|| said(reviewer, "username")),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_repository_is_named_by_its_full_name_or_its_owner() {
        assert_eq!(
            repository(&json!({ "repository": {
                "id": 99,
                "full_name": "team-eng/worker",
                "html_url": "https://code.test/team-eng/worker",
            } })),
            Some(WebhookRepository {
                external_id: Some("99".to_string()),
                organization_name: "team-eng".to_string(),
                repository_name: "worker".to_string(),
                web_url: Some("https://code.test/team-eng/worker".to_string()),
            })
        );
        assert_eq!(
            repository(
                &json!({ "repository": { "name": "worker", "owner": { "username": "team-eng" } } })
            )
            .map(|named| (named.organization_name, named.repository_name)),
            Some(("team-eng".to_string(), "worker".to_string()))
        );
        assert_eq!(
            repository(&json!({ "repository": { "name": "worker" } })),
            None
        );
    }

    #[test]
    fn a_comment_is_read_in_its_conversation() {
        let payload = json!({
            "action": "created",
            "sender": { "id": 7, "login": "octo" },
            "issue": { "number": 12, "title": "Fix the race", "html_url": "https://code.test/acme/web/pulls/12", "pull_request": {} },
            "comment": { "id": 88, "body": "@oneuptime review", "user": { "login": "someone-else" } },
        });
        assert_eq!(
            parse("issue_comment", &payload),
            CodeHostEvent::Comment(Box::new(CommentEvent {
                sender: WebhookActor {
                    id: Some("7".to_string()),
                    login: "octo".to_string(),
                    is_bot: false,
                },
                action: CommentAction::Created,
                surface: GitHubCommandSurface::PullRequest,
                conversation_number: 12,
                conversation_url: Some("https://code.test/acme/web/pulls/12".to_string()),
                conversation_title: Some("Fix the race".to_string()),
                comment_id: Some(88),
                body: "@oneuptime review".to_string(),
                body_before_edit: None,
                is_system_note: false,
            }))
        );
        let mut on_issue = payload.clone();
        on_issue["issue"]["pull_request"] = Value::Null;
        on_issue["action"] = json!("edited");
        on_issue["changes"] = json!({ "body": { "from": "before" } });
        match parse("issue_comment", &on_issue) {
            CodeHostEvent::Comment(comment) => {
                assert_eq!(comment.surface, GitHubCommandSurface::Issue);
                assert_eq!(comment.body_before_edit.as_deref(), Some("before"));
            }
            other => assert_eq!(other, CodeHostEvent::Unsupported("a comment")),
        }
        match parse("pull_request_comment", &on_issue) {
            CodeHostEvent::Comment(comment) => {
                assert_eq!(comment.surface, GitHubCommandSurface::PullRequest);
            }
            other => assert_eq!(other, CodeHostEvent::Unsupported("a comment")),
        }
        for (payload, reason) in [
            (json!({}), "missing-comment"),
            (json!({ "comment": {} }), "missing-sender"),
            (
                json!({ "comment": { "user": { "username": "octo" } } }),
                "no-conversation-number",
            ),
        ] {
            assert_eq!(
                parse("issue_comment", &payload),
                CodeHostEvent::Unsupported(reason)
            );
        }
        assert_eq!(
            parse("push", &payload),
            CodeHostEvent::Unsupported("event-not-interactive")
        );
    }

    fn pull_request(action: &str, changes: Value) -> Option<PullRequestEvent> {
        let mut pull_request = json!({
            "number": 12,
            "title": "Fix the race",
            "state": "open",
            "merged": false,
            "user": { "id": 7, "login": "octo" },
            "head": { "ref": "fix-race", "sha": "0a1b2c3d", "repo": { "id": 5 } },
            "base": { "ref": "main", "repo": { "id": 5 } },
        });
        if let (Some(all), Some(changes)) = (pull_request.as_object_mut(), changes.as_object()) {
            all.extend(changes.clone());
        }
        match parse(
            "pull_request",
            &json!({
                "action": action,
                "pull_request": pull_request,
                "requested_reviewer": { "username": "oneuptime-bot" },
            }),
        ) {
            CodeHostEvent::PullRequest(event) => Some(*event),
            _ => None,
        }
    }

    #[test]
    fn a_pull_request_says_what_happened_to_it() {
        let opened = pull_request("opened", json!({}));
        let opened = opened.as_ref();
        assert_eq!(opened.map(|e| e.action), Some(PullRequestAction::Opened));
        assert_eq!(
            opened.map(|e| (e.is_open, e.is_from_fork, e.is_draft)),
            Some((true, false, false))
        );
        // With no sender, whoever opened it is taken for them.
        assert_eq!(opened.map(|e| e.sender.login.as_str()), Some("octo"));
        assert_eq!(
            opened.and_then(|e| e.requested_reviewer_login.as_deref()),
            Some("oneuptime-bot")
        );
        assert_eq!(
            pull_request("synchronized", json!({})).map(|e| e.action),
            Some(PullRequestAction::Synchronize)
        );

        let merged = pull_request(
            "closed",
            json!({ "state": "closed", "merged": true, "merge_commit_sha": "deadbeef", "merged_at": "2026-12-16T10:00:00Z" }),
        );
        let merged = merged.as_ref();
        assert_eq!(merged.map(|e| e.action), Some(PullRequestAction::Merged));
        assert_eq!(
            merged.and_then(|e| e.merge_commit_sha.as_deref()),
            Some("deadbeef")
        );
        assert!(merged.is_some_and(|e| e.merged_at.is_some() && !e.is_open));

        // A fork's branch, and a ref that is no branch at all (AGit).
        for head in [
            json!({ "head": { "ref": "fix-race", "repo": { "id": 9 } } }),
            json!({ "head": { "ref": "fix-race", "repo": null } }),
            json!({ "head": { "ref": "refs/pull/12/head", "repo": { "id": 5 } } }),
        ] {
            assert_eq!(
                pull_request("opened", head).map(|e| e.is_from_fork),
                Some(true)
            );
        }
        assert_eq!(
            pull_request("opened", json!({ "title": " wip: fix" })).map(|e| e.is_draft),
            Some(true)
        );
        assert_eq!(
            parse("pull_request", &json!({ "pull_request": {} })),
            CodeHostEvent::Unsupported("no-pull-request-number")
        );
    }
}
