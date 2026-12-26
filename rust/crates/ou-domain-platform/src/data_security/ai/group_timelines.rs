//! What each issue's timeline says of its group's fix, as OneUptime AI proposes, dismisses, or
//! expires it (Node's `Server/Utils/AI/DataSecurity/DataSecurityIssueGroupTimelines.ts` at
//! `9d77202ce4e`, `#10741`).
//!
//! An issue's timeline is read by everyone who may read the issue — including a reader held to
//! labels — so every line names nothing beyond the issue's own store and its cause: never how
//! many issues the group holds, another store, the proposal's title, or a dismissal's reason.

use super::analysis::PURPLE_500;
use super::plan::ProposalKind;
use crate::data_security::feed::{GRAY_500, ISSUE_FEED};
use crate::data_security::reconciler::status;
use crate::data_security::response::actions::ResponseAction;
use chrono::{DateTime, Utc};
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most issues one proposal writes on: a proposal for more is quiet (`MAX_TIMELINE_ISSUES`).
pub const MAX_TIMELINE_ISSUES: usize = 200;

/// The most lines written at once (`MAX_TIMELINE_BATCH`).
pub const MAX_TIMELINE_BATCH: usize = 20;

/// Why a group's proposal expired (`GroupProposalExpiry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupProposalExpiry {
    /// None of the group's issues is open any more.
    NoLongerNeeded,
    /// What the group stood for no longer says what made its issues.
    NoLongerGrouped,
    /// The fix of that part was asked for from the Issues list, or by a security playbook.
    FixAskedForAnotherWay,
}

/// The Dashboard's Data Security > AI page URL (`getDataSecurityAiPageUrl`).
pub fn data_security_ai_page_url(dashboard: &DashboardUrl, project_id: Uuid) -> String {
    format!(
        "{}/{project_id}/data-security/ai",
        dashboard.as_str().trim_end_matches('/')
    )
}

fn read_ids(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| is_js_uuid(id))
        .map(str::to_lowercase)
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// `getProposalActionOfIssues`: the response action each issue's store takes in a one-approval
/// proposal, by issue id.
pub fn proposal_action_of_issues(plan: Option<&Value>) -> HashMap<String, String> {
    let mut actions = HashMap::new();
    let Some(entries) = plan
        .and_then(|p| p.get("actions"))
        .and_then(Value::as_array)
    else {
        return actions;
    };
    for entry in entries {
        let Some(action) = entry
            .get("action")
            .and_then(Value::as_str)
            .filter(|raw| ResponseAction::parse(raw).is_some())
        else {
            continue;
        };
        for issue_id in read_ids(entry.get("issueIds")) {
            actions.insert(issue_id, action.to_string());
        }
    }
    actions
}

/// `getGroupProposedLine`: the line an issue's timeline says when OneUptime AI proposes its
/// group's fix.
pub fn group_proposed_line(
    kind: ProposalKind,
    action: Option<&str>,
    ai_page_url: &str,
) -> MarkdownText {
    let where_link = FeedMarkdown::link(MarkdownArg::Text("Data Security > AI"), ai_page_url);
    if kind == ProposalKind::FixIssueGroupInCode {
        return FeedMarkdown::template(
            &[
                "OneUptime AI proposes one pull request that fixes this issue's cause, in the code that declares its store. It waits for a person to approve or dismiss it in ",
                ".",
            ],
            &[MarkdownArg::Markdown(&where_link)],
        );
    }
    match action.filter(|a| !a.is_empty()) {
        Some(action) => FeedMarkdown::template(
            &[
                "OneUptime AI proposes to fix this issue's cause through its store's cloud connection: **",
                "**. It always waits for a person to approve or dismiss it in ",
                ".",
            ],
            &[
                MarkdownArg::Text(action),
                MarkdownArg::Markdown(&where_link),
            ],
        ),
        None => FeedMarkdown::template(
            &[
                "OneUptime AI proposes to fix this issue's cause through its store's cloud connection. It always waits for a person to approve or dismiss it in ",
                ".",
            ],
            &[MarkdownArg::Markdown(&where_link)],
        ),
    }
}

/// `getGroupDismissedLine`.
pub fn group_dismissed_line(ai_page_url: &str) -> MarkdownText {
    let where_link = FeedMarkdown::link(MarkdownArg::Text("Data Security > AI"), ai_page_url);
    FeedMarkdown::template(
        &[
            "Dismissed OneUptime AI's proposal to fix this issue's cause. Why is on the proposal, in ",
            ".",
        ],
        &[MarkdownArg::Markdown(&where_link)],
    )
}

/// `getGroupExpiredLine`.
pub fn group_expired_line(
    why: GroupProposalExpiry,
    by_person: bool,
    by_playbook: bool,
) -> MarkdownText {
    let text = if why == GroupProposalExpiry::NoLongerNeeded {
        "OneUptime AI's proposal to fix this issue's cause expired: it is no longer needed."
    } else if why == GroupProposalExpiry::NoLongerGrouped {
        "OneUptime AI's proposal to fix this issue's cause expired: the issues it was for are no longer taken to have one cause."
    } else if by_playbook {
        "OneUptime AI's proposal to fix this issue's cause expired: a security playbook asked for the fix instead."
    } else if by_person {
        "OneUptime AI's proposal to fix this issue's cause expired: the fix was asked for from the Issues list instead."
    } else {
        "OneUptime AI's proposal to fix this issue's cause expired: the fix was asked for another way."
    };
    FeedMarkdown::template(&[text], &[])
}

/// `readProposalIssueIds`: the issues a group's proposal is for.
pub async fn read_proposal_issue_ids(
    pool: &PgPool,
    project_id: Uuid,
    plan: Option<&Value>,
    group_id: Option<Uuid>,
) -> Result<Vec<String>, sqlx::Error> {
    let listed = read_ids(plan.and_then(|p| p.get("issueIds")));
    if !listed.is_empty() {
        return Ok(listed);
    }
    let store_ids: Vec<Uuid> = read_ids(plan.and_then(|p| p.get("storeIds")))
        .into_iter()
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let Some(group_id) = group_id.filter(|_| !store_ids.is_empty()) else {
        return Ok(Vec::new());
    };
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
             AND "dataStoreId" = ANY($3) AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(group_id)
    .bind(&store_ids)
    .bind(i64::try_from(MAX_TIMELINE_ISSUES + 1).unwrap_or(201))
    .fetch_all(pool)
    .await?;
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .map(|id| id.to_string())
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

/// `readWaitingIssueIds`: the issues the group's proposals of `kind` that still wait are for.
pub async fn read_waiting_issue_ids(
    pool: &PgPool,
    project_id: Uuid,
    group_id: Uuid,
    kind: ProposalKind,
) -> HashSet<String> {
    let rows: Result<Vec<Option<Value>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "plan" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
             AND "kind" = $3 AND "status" = 'Proposed' AND "deletedAt" IS NULL
           LIMIT 10"#,
    )
    .bind(project_id)
    .bind(group_id)
    .bind(kind.as_str())
    .fetch_all(pool)
    .await;
    let plans = match rows {
        Ok(plans) => plans,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read what group {group_id}'s waiting proposals are for: {error}"
            );
            return HashSet::new();
        }
    };
    let mut issue_ids = HashSet::new();
    for plan in plans {
        match read_proposal_issue_ids(pool, project_id, plan.as_ref(), Some(group_id)).await {
            Ok(ids) => issue_ids.extend(ids),
            Err(error) => {
                tracing::error!(
                    "DataSecurity AI: could not read what group {group_id}'s waiting proposals are for: {error}"
                );
            }
        }
    }
    issue_ids
}

async fn keep_open(
    pool: &PgPool,
    project_id: Uuid,
    issue_ids: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    if issue_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut open = HashSet::new();
    for batch in issue_ids.chunks(MAX_TIMELINE_ISSUES) {
        let uuids: Vec<Uuid> = batch
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if uuids.is_empty() {
            continue;
        }
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "_id" = ANY($2)
                 AND "status" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&uuids)
        .bind(status::OPEN)
        .fetch_all(pool)
        .await?;
        for id in found {
            open.insert(id.to_string());
        }
    }
    Ok(issue_ids
        .iter()
        .filter(|id| open.contains(*id))
        .cloned()
        .collect())
}

#[allow(clippy::too_many_arguments)]
async fn write_lines<F>(
    service: &PgService,
    project_id: Uuid,
    issue_ids: &[String],
    event_type: &str,
    color: &str,
    proposal_id: Option<&str>,
    user_id: Option<&str>,
    line_of: F,
) -> usize
where
    F: Fn(&str) -> MarkdownText,
{
    let capped = &issue_ids[..issue_ids.len().min(MAX_TIMELINE_ISSUES)];
    let proposal_uuid = proposal_id.filter(|id| is_js_uuid(id));
    for batch in capped.chunks(MAX_TIMELINE_BATCH) {
        for issue_id in batch {
            let mut extra = Map::new();
            if let Some(pid) = proposal_uuid {
                extra.insert("dataSecurityAiProposalId".to_string(), json!(pid));
            }
            create_feed_item(
                service,
                ISSUE_FEED,
                FeedItem {
                    record_id: issue_id.clone(),
                    project_id: project_id.to_string(),
                    event_type: event_type.to_string(),
                    feed_info_in_markdown: line_of(issue_id).as_str().to_string(),
                    display_color: Some(color.to_string()),
                    user_id: user_id.map(str::to_string),
                    extra,
                    ..FeedItem::default()
                },
            )
            .await;
        }
    }
    capped.len()
}

/// `DataSecurityIssueGroupTimelines.onProposed`: never throws.
#[allow(clippy::too_many_arguments)]
pub async fn on_proposed(
    service: &PgService,
    pool: &PgPool,
    dashboard: &DashboardUrl,
    project_id: Uuid,
    proposal_id: &str,
    kind: ProposalKind,
    plan: &Value,
    group_id: Uuid,
    told_already: &HashSet<String>,
) -> usize {
    let issue_ids = match read_proposal_issue_ids(pool, project_id, Some(plan), Some(group_id))
        .await
    {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not tell the issues of group {group_id} that its fix is proposed: {error}"
            );
            return 0;
        }
    };
    let open = match keep_open(pool, project_id, &issue_ids).await {
        Ok(open) => open,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not tell the issues of group {group_id} that its fix is proposed: {error}"
            );
            return 0;
        }
    };
    if open.len() > MAX_TIMELINE_ISSUES {
        return 0;
    }
    let actions = proposal_action_of_issues(Some(plan));
    let ai_page_url = data_security_ai_page_url(dashboard, project_id);
    let to_tell: Vec<String> = open
        .into_iter()
        .filter(|id| !told_already.contains(id))
        .collect();
    write_lines(
        service,
        project_id,
        &to_tell,
        "AiProposed",
        PURPLE_500,
        Some(proposal_id),
        None,
        |issue_id| {
            group_proposed_line(
                kind,
                actions.get(issue_id).map(String::as_str),
                &ai_page_url,
            )
        },
    )
    .await
}

/// `DataSecurityIssueGroupTimelines.onDismissed`: never throws.
#[allow(clippy::too_many_arguments)]
pub async fn on_dismissed(
    service: &PgService,
    pool: &PgPool,
    dashboard: &DashboardUrl,
    project_id: Uuid,
    proposal_id: Uuid,
    plan: Option<&Value>,
    group_id: Option<Uuid>,
    user_id: Option<&str>,
) -> usize {
    let issue_ids = match read_proposal_issue_ids(pool, project_id, plan, group_id).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not tell the issues of a dismissed group proposal {proposal_id}: {error}"
            );
            return 0;
        }
    };
    if issue_ids.len() > MAX_TIMELINE_ISSUES {
        return 0;
    }
    let ai_page_url = data_security_ai_page_url(dashboard, project_id);
    let pid = proposal_id.to_string();
    write_lines(
        service,
        project_id,
        &issue_ids,
        "AiProposalDismissed",
        GRAY_500,
        Some(&pid),
        user_id,
        |_| group_dismissed_line(&ai_page_url),
    )
    .await
}

/// `DataSecurityIssueGroupTimelines.expireWaitingForGroup`: claims each waiting proposal one by
/// one, transitions it to `Expired`, and writes on each issue it was for. Never throws.
#[allow(clippy::too_many_arguments)]
pub async fn expire_waiting_for_group(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    group_id: Uuid,
    kinds: Option<&[ProposalKind]>,
    at: DateTime<Utc>,
    why: GroupProposalExpiry,
    user_id: Option<&str>,
    by_playbook: bool,
) -> usize {
    if kinds.is_some_and(|list| list.is_empty()) {
        return 0;
    }
    let rows: Result<Vec<(Uuid, Option<Value>)>, sqlx::Error> = match kinds {
        Some(kinds) => {
            let kind_strs: Vec<String> = kinds.iter().map(|k| k.as_str().to_string()).collect();
            sqlx::query_as(
                r#"SELECT "_id", "plan" FROM "DataSecurityAiProposal"
                   WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
                     AND "status" = 'Proposed' AND "kind" = ANY($3) AND "deletedAt" IS NULL
                   LIMIT 10"#,
            )
            .bind(project_id)
            .bind(group_id)
            .bind(&kind_strs)
            .fetch_all(pool)
            .await
        }
        None => {
            sqlx::query_as(
                r#"SELECT "_id", "plan" FROM "DataSecurityAiProposal"
                   WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
                     AND "status" = 'Proposed' AND "deletedAt" IS NULL
                   LIMIT 10"#,
            )
            .bind(project_id)
            .bind(group_id)
            .fetch_all(pool)
            .await
        }
    };
    let waiting = match rows {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not settle what group {group_id}'s fix still waited for: {error}"
            );
            return 0;
        }
    };
    let mut expired = 0usize;
    for (proposal_id, plan) in waiting {
        let claimed = match sqlx::query(
            r#"UPDATE "DataSecurityAiProposal"
               SET "status" = 'Expired', "expiredAt" = $2, "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL"#,
        )
        .bind(proposal_id)
        .bind(at)
        .execute(pool)
        .await
        {
            Ok(res) => res.rows_affected(),
            Err(error) => {
                tracing::error!(
                    "DataSecurity AI: could not settle what group {group_id}'s fix still waited for: {error}"
                );
                continue;
            }
        };
        if claimed == 0 {
            continue;
        }
        expired += 1;
        let issue_ids = match read_proposal_issue_ids(
            pool,
            project_id,
            plan.as_ref(),
            Some(group_id),
        )
        .await
        {
            Ok(ids) => ids,
            Err(error) => {
                tracing::error!(
                        "DataSecurity AI: could not read issues of expired proposal {proposal_id}: {error}"
                    );
                continue;
            }
        };
        if issue_ids.len() > MAX_TIMELINE_ISSUES {
            continue;
        }
        let pid = proposal_id.to_string();
        let line_user = if why == GroupProposalExpiry::FixAskedForAnotherWay {
            user_id
        } else {
            None
        };
        write_lines(
            service,
            project_id,
            &issue_ids,
            "AiProposalExpired",
            GRAY_500,
            Some(&pid),
            line_user,
            |_| group_expired_line(why, user_id.is_some(), by_playbook),
        )
        .await;
    }
    expired
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_timeline_lines_match_node_wording() {
        let url = "https://oneuptime.com/dashboard/p1/data-security/ai";
        assert_eq!(
            group_proposed_line(ProposalKind::FixIssueGroupInCode, None, url).as_str(),
            "OneUptime AI proposes one pull request that fixes this issue's cause, in the code that declares its store. It waits for a person to approve or dismiss it in [Data Security > AI](https://oneuptime.com/dashboard/p1/data-security/ai)."
        );
        assert_eq!(
            group_proposed_line(
                ProposalKind::FixIssueGroupInCloud,
                Some("Block public access"),
                url
            )
            .as_str(),
            "OneUptime AI proposes to fix this issue's cause through its store's cloud connection: **Block public access**. It always waits for a person to approve or dismiss it in [Data Security > AI](https://oneuptime.com/dashboard/p1/data-security/ai)."
        );
        assert_eq!(
            group_dismissed_line(url).as_str(),
            "Dismissed OneUptime AI's proposal to fix this issue's cause. Why is on the proposal, in [Data Security > AI](https://oneuptime.com/dashboard/p1/data-security/ai)."
        );
        assert_eq!(
            group_expired_line(GroupProposalExpiry::NoLongerNeeded, false, false).as_str(),
            "OneUptime AI's proposal to fix this issue's cause expired: it is no longer needed."
        );
        assert_eq!(
            group_expired_line(GroupProposalExpiry::NoLongerGrouped, false, false).as_str(),
            "OneUptime AI's proposal to fix this issue's cause expired: the issues it was for are no longer taken to have one cause."
        );
        assert_eq!(
            group_expired_line(GroupProposalExpiry::FixAskedForAnotherWay, true, false).as_str(),
            "OneUptime AI's proposal to fix this issue's cause expired: the fix was asked for from the Issues list instead."
        );
        assert_eq!(
            group_expired_line(GroupProposalExpiry::FixAskedForAnotherWay, false, true).as_str(),
            "OneUptime AI's proposal to fix this issue's cause expired: a security playbook asked for the fix instead."
        );
    }
}
