//! Approving, editing, and refusing undo on group fix proposals (`FixIssueGroupInCode` and
//! `FixIssueGroupInCloud`, Node's
//! `Server/Utils/AI/DataSecurity/Actions/IssueGroupFixActions.ts` at `9d77202ce4e`).

use super::owners::actions::ChangeMade;
use crate::caller_guard::caller_holds_any;
use crate::data_security::group_fix::{
    GroupFixDesk, GroupFixPart, RunGroupFixOptions, CLOUD_FIX_PERMISSIONS,
    CLOUD_FIX_REFUSED_MESSAGE, GROUP_PULL_REQUEST_PERMISSIONS, GROUP_PULL_REQUEST_REFUSED_MESSAGE,
};
use crate::data_security::response::actions::ResponseAction;
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::{DbError, InteractionProps};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

fn holds_any_of(props: &InteractionProps, permissions: &[&str]) -> bool {
    props.is_root || props.is_master_admin || caller_holds_any(props, permissions)
}

fn read_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| is_js_uuid(id))
        .map(str::to_string)
        .collect()
}

fn group_id_of(group_id: Option<Uuid>, plan: Option<&Value>) -> String {
    group_id.map(|id| id.to_string()).unwrap_or_else(|| {
        plan.and_then(|p| p.get("groupId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    })
}

/// `readStoreActions`: the action a one-approval proposal said each of its stores takes, by
/// lowercased store id.
pub fn read_store_actions(plan: Option<&Value>) -> HashMap<String, String> {
    let mut actions = HashMap::new();
    let Some(plan) = plan.and_then(Value::as_object) else {
        return actions;
    };
    if let Some(entries) = plan
        .get("actions")
        .and_then(Value::as_array)
        .filter(|e| !e.is_empty())
    {
        for entry in entries {
            let Some(action) = entry
                .get("action")
                .and_then(Value::as_str)
                .filter(|raw| ResponseAction::parse(raw).is_some())
            else {
                continue;
            };
            for id in read_ids(entry.get("storeIds")) {
                actions.insert(id.to_lowercase(), action.to_string());
            }
        }
        return actions;
    }
    if let Some(action) = plan
        .get("action")
        .and_then(Value::as_str)
        .filter(|raw| ResponseAction::parse(raw).is_some())
    {
        for id in read_ids(plan.get("storeIds")) {
            actions.insert(id.to_lowercase(), action.to_string());
        }
    }
    actions
}

/// `FixIssueGroupInCodeAction.readChanges`: validates `{ codeRepositoryId }`.
pub fn read_fix_group_in_code_changes(changes: &Value) -> Result<String, DbError> {
    let Some(obj) = changes.as_object() else {
        return Err(DbError::BadData(
            "Say what you changed before approving.".to_string(),
        ));
    };
    let Some(repo_id) = obj
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .filter(|id| is_js_uuid(id))
    else {
        return Err(DbError::BadData(
            "Choose the repository the pull request goes to.".to_string(),
        ));
    };
    Ok(repo_id.to_string())
}

/// `FixIssueGroupInCloudAction.readChanges`: validates `{ includeDataStoreIds }`.
pub fn read_fix_group_in_cloud_changes(changes: &Value) -> Result<Vec<String>, DbError> {
    let Some(obj) = changes.as_object() else {
        return Err(DbError::BadData(
            "Say what you changed before approving.".to_string(),
        ));
    };
    Ok(read_ids(obj.get("includeDataStoreIds")))
}

/// `FixIssueGroupInCodeAction.getApproveRefusal`.
pub fn fix_group_in_code_approve_refusal(props: &InteractionProps) -> Option<String> {
    if holds_any_of(props, &GROUP_PULL_REQUEST_PERMISSIONS) {
        None
    } else {
        Some(GROUP_PULL_REQUEST_REFUSED_MESSAGE.to_string())
    }
}

/// `FixIssueGroupInCodeAction.getUndoRefusal`.
pub fn fix_group_in_code_undo_refusal() -> &'static str {
    "A pull request is closed where it was opened: close it in Code, or on its repository. Nothing in your cloud changed."
}

/// `FixIssueGroupInCloudAction.getApproveRefusal`.
pub fn fix_group_in_cloud_approve_refusal(props: &InteractionProps) -> Option<String> {
    if holds_any_of(props, &CLOUD_FIX_PERMISSIONS) {
        None
    } else {
        Some(CLOUD_FIX_REFUSED_MESSAGE.to_string())
    }
}

/// `FixIssueGroupInCloudAction.getUndoRefusal`.
pub fn fix_group_in_cloud_undo_refusal() -> &'static str {
    "Data Security does not change a cloud setting back by itself: set it back in each store's cloud console. Each store's timeline says what was changed."
}

/// `FixIssueGroupInCodeAction.apply`.
pub async fn apply_fix_group_in_code(
    desk: &GroupFixDesk<'_>,
    project_id: Uuid,
    group_id: Option<Uuid>,
    plan: Option<&Value>,
    props: &InteractionProps,
    code_repository_id_override: Option<&str>,
) -> Result<ChangeMade, DbError> {
    let planned = plan
        .and_then(|p| p.get("repositoryId"))
        .and_then(Value::as_str);
    let gid = group_id_of(group_id, plan);
    let result = desk
        .run(
            project_id,
            &gid,
            props,
            &RunGroupFixOptions {
                code_repository_id: code_repository_id_override.or(planned),
                parts: Some(vec![GroupFixPart::PullRequest]),
                rules: StartedByRules::kept_in(plan),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    let Some(pr) = result.pull_request else {
        return Err(DbError::BadData(
            "This group has no stores declared as code any more, so no pull request was asked for."
                .to_string(),
        ));
    };
    let Some(ai_run_id) = pr.ai_run_id else {
        let msg = if pr.message.is_empty() {
            "This group has no stores declared as code any more, so no pull request was asked for."
                .to_string()
        } else {
            pr.message
        };
        return Err(DbError::BadData(msg));
    };
    let summary_markdown = if pr.was_already_asked == Some(true) {
        "The group's pull request was already on its way.".to_string()
    } else {
        "OneUptime AI is writing one pull request for the cause, in the code that declares the group's stores. It appears under Code, and on each of the group's issues.".to_string()
    };
    Ok(ChangeMade {
        result: json!({ "aiRunId": ai_run_id }),
        summary_markdown,
    })
}

/// `FixIssueGroupInCloudAction.apply`.
pub async fn apply_fix_group_in_cloud(
    desk: &GroupFixDesk<'_>,
    project_id: Uuid,
    group_id: Option<Uuid>,
    plan: Option<&Value>,
    props: &InteractionProps,
    include_data_store_ids: Vec<String>,
) -> Result<ChangeMade, DbError> {
    let mut listed = read_ids(plan.and_then(|p| p.get("storeIds")));
    listed.extend(read_ids(plan.and_then(|p| p.get("leftOutStoreIds"))));
    let gid = group_id_of(group_id, plan);
    let result = desk
        .run(
            project_id,
            &gid,
            props,
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                include_data_store_ids,
                only_data_store_ids: Some(listed),
                only_store_actions: Some(read_store_actions(plan)),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    let Some(cloud) = result.cloud else {
        return Err(DbError::BadData(
            "None of this group's stores made in the console can be changed from here any more, so nothing was done."
                .to_string(),
        ));
    };
    if let Some(refusal) = cloud.refusal {
        return Err(DbError::NotAuthorized(refusal));
    }

    let outcomes = if cloud.actions.is_empty() {
        vec![crate::data_security::group_fix::GroupCloudOutcome {
            action: cloud.action,
            changed: 0,
            unchanged: 0,
            failed: 0,
        }]
    } else {
        cloud.actions.clone()
    };
    let mut parts: Vec<MarkdownText> = outcomes
        .iter()
        .map(|entry| {
            let changed_s = entry.changed.to_string();
            let unchanged_s = entry.unchanged.to_string();
            if entry.failed > 0 {
                let failed_s = entry.failed.to_string();
                FeedMarkdown::template(
                    &[
                        "**",
                        "** on the group's stores made in the console: ",
                        " changed, ",
                        " already as they should be, ",
                        " could not be changed.",
                    ],
                    &[
                        MarkdownArg::Text(entry.action.as_str()),
                        MarkdownArg::Text(&changed_s),
                        MarkdownArg::Text(&unchanged_s),
                        MarkdownArg::Text(&failed_s),
                    ],
                )
            } else {
                FeedMarkdown::template(
                    &[
                        "**",
                        "** on the group's stores made in the console: ",
                        " changed, ",
                        " already as they should be.",
                    ],
                    &[
                        MarkdownArg::Text(entry.action.as_str()),
                        MarkdownArg::Text(&changed_s),
                        MarkdownArg::Text(&unchanged_s),
                    ],
                )
            }
        })
        .collect();
    parts.push(FeedMarkdown::template(
        &["Each store's timeline says what was done, and each issue resolves on its own once its check passes."],
        &[],
    ));
    let args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    let summary_markdown = FeedMarkdown::join(&args, " ").as_str().to_string();

    Ok(ChangeMade {
        result: json!({
            "action": cloud.action.as_str(),
            "actions": cloud.actions,
            "changed": cloud.changed,
            "unchanged": cloud.unchanged,
            "failed": cloud.failed.len(),
            "changedIssueIds": cloud.changed_issue_ids.unwrap_or_default(),
        }),
        summary_markdown,
    })
}
