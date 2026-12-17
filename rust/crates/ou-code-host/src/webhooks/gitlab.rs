//! GitLab's webhooks (Node's `GitLabWebhookParser`): `Note Hook` (comments on issues and
//! merge requests, those on a diff among them), `Merge Request Hook` and `Pipeline Hook`.

use serde_json::{Map, Value};

use super::{
    is_code_host_bot_login, number, object, said, text, CodeHostEvent, CommentAction, CommentEvent,
    PipelineEvent, PullRequestAction, PullRequestEvent, WebhookActor, WebhookRepository,
};
use crate::github::command::GitHubCommandSurface;
use crate::hosts::types::{is_commit_sha, read_id, read_moment};

/// What starts the title of a draft (`DRAFT_TITLE_PREFIXES`).
const DRAFT_TITLE_PREFIXES: [&str; 6] = ["draft:", "[draft]", "(draft)", "wip:", "[wip]", "(wip)"];

/// The users GitLab itself writes as (`GITLAB_SYSTEM_BOT_LOGINS`).
const GITLAB_SYSTEM_BOT_LOGINS: [&str; 4] = ["ghost", "support-bot", "alert-bot", "gitlab-bot"];

/// `value` is `true`.
fn is_true(object: Option<&Map<String, Value>>, key: &str) -> bool {
    object.and_then(|object| object.get(key)) == Some(&Value::Bool(true))
}

/// An id under `key`, when there is one.
fn id(object: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    Some(read_id(object.and_then(|object| object.get(key)))).filter(|id| !id.is_empty())
}

fn is_draft_title(title: &str) -> bool {
    let start = title.trim_start().to_lowercase();
    DRAFT_TITLE_PREFIXES
        .iter()
        .any(|prefix| start.starts_with(prefix))
}

/// Whether `login`, as `user` describes them, is a bot (`isGitLabBotActor`).
fn is_bot(login: &str, user: Option<&Map<String, Value>>) -> bool {
    is_true(user, "bot")
        || GITLAB_SYSTEM_BOT_LOGINS.contains(&login.trim().to_lowercase().as_str())
        || is_code_host_bot_login(login)
}

/// Who the delivery is from (`extractUser`).
fn read_user(payload: &Value) -> Option<WebhookActor> {
    let user = object(payload.get("user"));
    let login = said(user, "username")?;
    Some(WebhookActor {
        id: id(user, "id"),
        is_bot: is_bot(&login, user),
        login,
    })
}

/// The project a delivery is about (`extractRepository`): its path split at the last slash,
/// as GitLab's groups nest (`acme/platform/backend/checkout-api`).
pub fn repository(payload: &Value) -> Option<WebhookRepository> {
    let project = object(payload.get("project"));
    let path = text(project, "path_with_namespace");
    let (organization_name, repository_name) = path
        .rsplit_once('/')
        .filter(|(owner, name)| !owner.is_empty() && !name.is_empty())
        .map(|(owner, name)| (owner.to_string(), name.to_string()))
        .or_else(|| Some((said(project, "namespace")?, said(project, "name")?)))?;
    Some(WebhookRepository {
        external_id: id(project, "id"),
        organization_name,
        repository_name,
        web_url: said(project, "web_url"),
    })
}

/// The event a delivery is: `X-Gitlab-Event`, else what its payload says
/// (`extractEventName`).
pub fn event_name(header: Option<&str>, payload: &Value) -> String {
    header
        .map(str::trim)
        .filter(|event| !event.is_empty())
        .map_or_else(
            || text(payload.as_object(), "object_kind").to_lowercase(),
            str::to_string,
        )
}

/// What a delivery of `event` says (`parse`).
pub fn parse(event: &str, payload: &Value) -> CodeHostEvent {
    match event.trim().to_lowercase().as_str() {
        "note hook" | "note" => read_note(payload),
        "merge request hook" | "merge_request" => read_merge_request(payload),
        "pipeline hook" | "pipeline" => read_pipeline(payload),
        _ => CodeHostEvent::Unsupported("event-not-interactive"),
    }
}

/// A comment (`parseNoteHook`). One on a confidential issue is read by nobody but the
/// people the issue is open to, so it asks nothing.
fn read_note(payload: &Value) -> CodeHostEvent {
    let body = payload.as_object();
    if text(body, "event_type").to_lowercase() == "confidential_note" {
        return CodeHostEvent::Unsupported("confidential-note-not-supported");
    }
    let Some(sender) = read_user(payload) else {
        return CodeHostEvent::Unsupported("missing-sender");
    };
    let attributes = object(payload.get("object_attributes"));
    if attributes.is_none() {
        return CodeHostEvent::Unsupported("missing-note-attributes");
    }
    let (surface, conversation) = match text(attributes, "noteable_type").as_str() {
        "MergeRequest" => (
            GitHubCommandSurface::PullRequest,
            object(payload.get("merge_request")),
        ),
        "Issue" => (GitHubCommandSurface::Issue, object(payload.get("issue"))),
        _ => return CodeHostEvent::Unsupported("noteable-type-not-supported"),
    };
    let Some(conversation_number) = number(conversation, "iid") else {
        return CodeHostEvent::Unsupported("no-conversation-number");
    };
    let action = match text(attributes, "action").to_lowercase().as_str() {
        "" | "create" => CommentAction::Created,
        "update" => CommentAction::Edited,
        "delete" => CommentAction::Deleted,
        _ => CommentAction::Other,
    };
    let body_before_edit = (action == CommentAction::Edited)
        .then(|| {
            payload
                .get("changes")
                .and_then(|changes| changes.get("note"))
                .and_then(|note| note.get("previous"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .flatten();
    CodeHostEvent::Comment(Box::new(CommentEvent {
        sender,
        action,
        surface,
        conversation_number,
        conversation_url: said(conversation, "url"),
        conversation_title: said(conversation, "title"),
        comment_id: number(attributes, "id"),
        body: said(attributes, "note").unwrap_or_else(|| text(attributes, "description")),
        body_before_edit,
        is_system_note: is_true(attributes, "system"),
    }))
}

/// A merge request (`parseMergeRequestHook`).
fn read_merge_request(payload: &Value) -> CodeHostEvent {
    let attributes = object(payload.get("object_attributes"));
    if attributes.is_none() {
        return CodeHostEvent::Unsupported("missing-merge-request-attributes");
    }
    let Some(request_number) = number(attributes, "iid") else {
        return CodeHostEvent::Unsupported("no-pull-request-number");
    };
    let sender = read_user(payload).unwrap_or_default();
    let title = text(attributes, "title");
    let state = text(attributes, "state").to_lowercase();
    let is_draft = is_true(attributes, "draft")
        || is_true(attributes, "work_in_progress")
        || is_draft_title(&title);
    let action = classify(attributes, object(payload.get("changes")), is_draft);
    let is_from_fork = match (
        id(attributes, "source_project_id"),
        id(attributes, "target_project_id"),
    ) {
        (Some(source), Some(target)) => source != target,
        _ => true,
    };
    let head_sha = said(
        object(attributes.and_then(|attributes| attributes.get("last_commit"))),
        "id",
    )
    .unwrap_or_else(|| text(attributes, "sha"));
    let is_merged = state == "merged" || action == PullRequestAction::Merged;
    let is_open = matches!(state.as_str(), "opened" | "locked")
        && action != PullRequestAction::Closed
        && !is_merged;
    let merge_commit_sha = is_merged
        .then(|| {
            [
                text(attributes, "merge_commit_sha"),
                text(attributes, "squash_commit_sha"),
                head_sha.clone(),
            ]
            .into_iter()
            .find(|sha| is_commit_sha(sha))
        })
        .flatten();
    let author_id = id(attributes, "author_id");
    let author = object(attributes.and_then(|attributes| attributes.get("author")));
    let author_login = said(author, "username").unwrap_or_else(|| {
        if author_id.is_some() && author_id == sender.id {
            sender.login.clone()
        } else {
            String::new()
        }
    });
    CodeHostEvent::PullRequest(Box::new(PullRequestEvent {
        author: WebhookActor {
            is_bot: is_bot(&author_login, author),
            id: author_id,
            login: author_login,
        },
        sender,
        action,
        number: request_number,
        title,
        html_url: said(attributes, "url"),
        is_open,
        is_merged,
        is_draft,
        is_from_fork,
        head_sha,
        head_ref_name: text(attributes, "source_branch"),
        base_ref_name: text(attributes, "target_branch"),
        merge_commit_sha,
        merged_at: is_merged
            .then(|| read_moment(attributes.and_then(|attributes| attributes.get("merged_at"))))
            .flatten(),
        requested_reviewer_login: None,
    }))
}

/// What happened to a merge request (`classifyMergeRequestAction`): GitLab says `oldrev` on an
/// `update` only when commits were pushed, and a draft marked ready by its `draft` or title.
fn classify(
    attributes: Option<&Map<String, Value>>,
    changes: Option<&Map<String, Value>>,
    is_draft: bool,
) -> PullRequestAction {
    match text(attributes, "action").to_lowercase().as_str() {
        "open" => PullRequestAction::Opened,
        "reopen" => PullRequestAction::Reopened,
        "close" => PullRequestAction::Closed,
        "merge" => PullRequestAction::Merged,
        "update" if said(attributes, "oldrev").is_some() => PullRequestAction::Synchronize,
        "update" => {
            let change = |key: &str| object(changes.and_then(|changes| changes.get(key)));
            let draft = change("draft");
            let was_draft_by_title =
                said(change("title"), "previous").is_some_and(|previous| is_draft_title(&previous));
            let is_ready = (is_true(draft, "previous")
                && draft.and_then(|draft| draft.get("current")) == Some(&Value::Bool(false)))
                || (was_draft_by_title && !is_draft);
            if is_ready {
                PullRequestAction::ReadyForReview
            } else {
                PullRequestAction::Other
            }
        }
        _ => PullRequestAction::Other,
    }
}

/// A pipeline (`parsePipelineHook`).
fn read_pipeline(payload: &Value) -> CodeHostEvent {
    let attributes = object(payload.get("object_attributes"));
    if attributes.is_none() {
        return CodeHostEvent::Unsupported("missing-pipeline-attributes");
    }
    let status = text(attributes, "status").to_lowercase();
    if status.is_empty() {
        return CodeHostEvent::Unsupported("missing-pipeline-status");
    }
    let merge_request = object(payload.get("merge_request"));
    CodeHostEvent::Pipeline(PipelineEvent {
        reference: said(attributes, "ref").unwrap_or_else(|| text(merge_request, "source_branch")),
        head_sha: said(attributes, "sha")
            .unwrap_or_else(|| text(object(payload.get("commit")), "id")),
        status,
        pull_request_number: number(merge_request, "iid"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn note(attributes: Value, rest: Value) -> Value {
        let mut payload = json!({
            "object_kind": "note",
            "user": { "id": 4, "username": "octo" },
            "merge_request": { "iid": 12, "url": "https://gitlab.test/acme/web/-/merge_requests/12", "title": "Fix the race" },
            "issue": { "iid": 3, "url": "https://gitlab.test/acme/web/-/issues/3", "title": "Race" },
            "object_attributes": attributes,
        });
        if let (Some(payload), Some(rest)) = (payload.as_object_mut(), rest.as_object()) {
            payload.extend(rest.clone());
        }
        payload
    }

    fn comment(payload: &Value) -> Option<CommentEvent> {
        match parse(&event_name(Some("Note Hook"), payload), payload) {
            CodeHostEvent::Comment(comment) => Some(*comment),
            _ => None,
        }
    }

    #[test]
    fn a_project_is_named_by_its_path_split_at_the_last_slash() {
        assert_eq!(
            repository(&json!({ "project": {
                "id": 7742,
                "path_with_namespace": "acme/platform/web",
                "web_url": "https://gitlab.test/acme/platform/web",
            } })),
            Some(WebhookRepository {
                external_id: Some("7742".to_string()),
                organization_name: "acme/platform".to_string(),
                repository_name: "web".to_string(),
                web_url: Some("https://gitlab.test/acme/platform/web".to_string()),
            })
        );
        assert_eq!(
            repository(&json!({ "project": { "namespace": "acme", "name": "web" } }))
                .map(|named| (named.organization_name, named.repository_name)),
            Some(("acme".to_string(), "web".to_string()))
        );
        for payload in [
            json!({}),
            json!({ "project": { "path_with_namespace": "web" } }),
        ] {
            assert_eq!(repository(&payload), None);
        }
    }

    #[test]
    fn a_note_is_a_comment_in_its_conversation() {
        let on_merge_request = note(
            json!({ "id": 77, "note": "@oneuptime review", "noteable_type": "MergeRequest" }),
            json!({}),
        );
        assert_eq!(
            comment(&on_merge_request),
            Some(CommentEvent {
                sender: WebhookActor {
                    id: Some("4".to_string()),
                    login: "octo".to_string(),
                    is_bot: false,
                },
                action: CommentAction::Created,
                surface: GitHubCommandSurface::PullRequest,
                conversation_number: 12,
                conversation_url: Some(
                    "https://gitlab.test/acme/web/-/merge_requests/12".to_string()
                ),
                conversation_title: Some("Fix the race".to_string()),
                comment_id: Some(77),
                body: "@oneuptime review".to_string(),
                body_before_edit: None,
                is_system_note: false,
            })
        );
        let edited = note(
            json!({ "note": "@oneuptime fix this", "noteable_type": "Issue", "action": "update", "system": true }),
            json!({ "changes": { "note": { "previous": "fix this" } } }),
        );
        let edited = comment(&edited);
        let edited = edited.as_ref();
        assert_eq!(edited.map(|c| c.action), Some(CommentAction::Edited));
        assert_eq!(edited.map(|c| c.conversation_number), Some(3));
        assert_eq!(edited.map(|c| c.surface), Some(GitHubCommandSurface::Issue));
        assert_eq!(
            edited.and_then(|c| c.body_before_edit.as_deref()),
            Some("fix this")
        );
        assert_eq!(edited.map(|c| c.is_system_note), Some(true));
    }

    #[test]
    fn a_note_oneuptime_does_not_answer_says_why() {
        for (payload, reason) in [
            (
                note(
                    json!({ "note": "x", "noteable_type": "Issue" }),
                    json!({ "event_type": "confidential_note" }),
                ),
                "confidential-note-not-supported",
            ),
            (
                note(json!({ "note": "x", "noteable_type": "Commit" }), json!({})),
                "noteable-type-not-supported",
            ),
            (
                note(json!({ "noteable_type": "Issue" }), json!({ "user": {} })),
                "missing-sender",
            ),
            (note(json!([]), json!({})), "missing-note-attributes"),
            (
                note(json!({ "noteable_type": "Issue" }), json!({ "issue": {} })),
                "no-conversation-number",
            ),
        ] {
            assert_eq!(
                parse("Note Hook", &payload),
                CodeHostEvent::Unsupported(reason)
            );
        }
        assert_eq!(
            parse("Push Hook", &json!({})),
            CodeHostEvent::Unsupported("event-not-interactive")
        );
        assert_eq!(
            event_name(Some("  "), &json!({ "object_kind": "Note" })),
            "note"
        );
    }

    fn merge_request(attributes: Value, changes: Value) -> Option<PullRequestEvent> {
        let mut all = json!({
            "iid": 12,
            "title": "Fix the race",
            "state": "opened",
            "source_project_id": 5,
            "target_project_id": 5,
            "source_branch": "fix-race",
            "target_branch": "main",
            "author_id": 4,
            "last_commit": { "id": "0a1b2c3d" },
        });
        if let (Some(all), Some(attributes)) = (all.as_object_mut(), attributes.as_object()) {
            all.extend(attributes.clone());
        }
        let payload = json!({
            "object_kind": "merge_request",
            "user": { "id": 4, "username": "octo" },
            "object_attributes": all,
            "changes": changes,
        });
        match parse("Merge Request Hook", &payload) {
            CodeHostEvent::PullRequest(event) => Some(*event),
            _ => None,
        }
    }

    #[test]
    fn a_merge_request_says_what_happened_to_it() {
        let action = |attributes: Value, changes: Value| {
            merge_request(attributes, changes).map(|event| event.action)
        };
        assert_eq!(
            action(json!({ "action": "open" }), Value::Null),
            Some(PullRequestAction::Opened)
        );
        assert_eq!(
            action(json!({ "action": "update", "oldrev": "abc" }), Value::Null),
            Some(PullRequestAction::Synchronize)
        );
        assert_eq!(
            action(
                json!({ "action": "update" }),
                json!({ "draft": { "previous": true, "current": false } })
            ),
            Some(PullRequestAction::ReadyForReview)
        );
        assert_eq!(
            action(
                json!({ "action": "update" }),
                json!({ "title": { "previous": "Draft: Fix the race" } })
            ),
            Some(PullRequestAction::ReadyForReview)
        );
        assert_eq!(
            action(
                json!({ "action": "update" }),
                json!({ "title": { "previous": "Fix it" } })
            ),
            Some(PullRequestAction::Other)
        );

        let merged = merge_request(
            json!({ "action": "merge", "state": "merged", "merge_commit_sha": null, "squash_commit_sha": "deadbeef", "merged_at": "2026-12-16T10:00:00Z" }),
            Value::Null,
        );
        let merged = merged.as_ref();
        assert_eq!(
            merged.map(|m| (m.is_merged, m.is_open)),
            Some((true, false))
        );
        assert_eq!(
            merged.and_then(|m| m.merge_commit_sha.as_deref()),
            Some("deadbeef")
        );
        assert!(merged.is_some_and(|m| m.merged_at.is_some()));
        assert_eq!(merged.map(|m| m.author.login.as_str()), Some("octo"));

        let fork = merge_request(json!({ "source_project_id": 9 }), Value::Null);
        assert_eq!(fork.map(|m| m.is_from_fork), Some(true));
        let draft = merge_request(json!({ "title": "WIP: Fix" }), Value::Null);
        assert_eq!(draft.map(|m| m.is_draft), Some(true));
    }

    #[test]
    fn a_pipeline_names_its_merge_request_or_branch() {
        let payload = json!({
            "object_attributes": { "id": 9, "ref": "fix-race", "sha": "0a1b2c3d", "status": "Failed" },
            "merge_request": { "iid": 12 },
        });
        assert_eq!(
            parse("Pipeline Hook", &payload),
            CodeHostEvent::Pipeline(PipelineEvent {
                reference: "fix-race".to_string(),
                head_sha: "0a1b2c3d".to_string(),
                status: "failed".to_string(),
                pull_request_number: Some(12),
            })
        );
        assert_eq!(
            parse("pipeline", &json!({ "object_attributes": {} })),
            CodeHostEvent::Unsupported("missing-pipeline-status")
        );
    }
}
