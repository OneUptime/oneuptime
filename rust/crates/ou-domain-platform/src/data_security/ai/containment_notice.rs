//! Containment email notice when OneUptime AI hides sensitive data without asking (Node's
//! `Server/Utils/DataSecurity/DataSecurityContainmentNotice.ts` at `9d77202ce4e`), owed from the
//! moment the change is noted as made ([`ChangeMadeWithoutAsking`]).

use super::scrub_action::containment_of_scrub;
use crate::data_security::feed::{issue_link, write_issue_line, IssueLine, BLUE_500};
use async_trait::async_trait;
use ou_markdown::SafeHtml;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_workers::catalog::JobDomain;
use ou_workers::cron::HandlerError;
use ou_workers::executors::support::{failed, ExecutorDeps};
use ou_workers::owed_notices::{simple_message, Notice, Telling, TIMELINE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// Most people one containment notice email goes to (`MAX_RECIPIENTS`).
const MAX_RECIPIENTS: i64 = 50;

/// Content of a containment notice email (`ContainmentNoticeContent`).
#[derive(Debug, Clone)]
pub struct ContainmentNoticeContent {
    pub title: String,
    pub rule_lines: Vec<MarkdownText>,
    pub proof_lines: Vec<MarkdownText>,
    pub action_lines: Vec<MarkdownText>,
}

/// What a change made without asking did, as its store's owners are told.
#[derive(Debug, Clone)]
pub struct Containment {
    /// The store's name.
    pub store_name: String,
    /// The service the store is of.
    pub service_id: Option<Uuid>,
    /// Whether it hid a secret, which is to be rotated.
    pub is_secret: bool,
    /// What the email says.
    pub content: ContainmentNoticeContent,
}

/// One recipient of a containment notice email.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NoticeRecipient {
    id: Uuid,
    email: String,
}

/// Subject line of the containment notice email (`getContainmentNoticeSubject`).
pub fn containment_notice_subject(data_store_name: &str, is_secret: bool) -> String {
    if is_secret {
        format!("Data Security: OneUptime AI hid a secret in {data_store_name} - rotate it")
    } else {
        format!("Data Security: OneUptime AI hid sensitive data in {data_store_name}")
    }
}

/// Markdown body of the containment notice email (`buildContainmentNoticeMarkdown`).
pub fn build_containment_notice_markdown(
    data_store_name: &str,
    content: &ContainmentNoticeContent,
    issue_url: &str,
    ai_url: &str,
) -> MarkdownText {
    let opening = FeedMarkdown::template(
        &[
            "OneUptime AI made a change to **",
            "** without asking, as your Data Security AI rules allow: **",
            "**.",
        ],
        &[
            MarkdownArg::Text(data_store_name),
            MarkdownArg::Text(&content.title),
        ],
    );
    let rule_args: Vec<MarkdownArg<'_>> = content
        .rule_lines
        .iter()
        .map(MarkdownArg::Markdown)
        .collect();
    let rules_list = FeedMarkdown::bullet_list(&rule_args, None);

    let mut parts: Vec<MarkdownText> = vec![opening, rules_list];
    if !content.proof_lines.is_empty() {
        parts.push(FeedMarkdown::template(
            &["How it was proven before anything was changed:"],
            &[],
        ));
        let proof_args: Vec<MarkdownArg<'_>> = content
            .proof_lines
            .iter()
            .map(MarkdownArg::Markdown)
            .collect();
        parts.push(FeedMarkdown::bullet_list(&proof_args, None));
    }
    parts.extend(content.action_lines.iter().cloned());
    parts.push(FeedMarkdown::template(
        &[
            "[Open the issue](",
            ") to see the change on its timeline. To take it back, press Undo there, or on [Data Security → AI](",
            "): the rules are deleted, and new telemetry is stored as it arrives again.",
        ],
        &[MarkdownArg::Text(issue_url), MarkdownArg::Text(ai_url)],
    ));
    let part_args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&part_args, "\n\n")
}

/// Collects recipients: owners of the store (direct users + team members) and owners of its
/// service (direct users + team members), deduplicated (`getRecipients`). Both are of the
/// project, in whose own rows they have their owners.
async fn get_recipients(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    service_id: Option<Uuid>,
) -> Result<Vec<NoticeRecipient>, sqlx::Error> {
    let mut ids: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut add = |rows: Vec<Uuid>| {
        for id in rows {
            if seen.insert(id) {
                ids.push(id);
            }
        }
    };

    let store_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "DataStoreOwnerUser"
           WHERE "dataStoreId" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL
           LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_RECIPIENTS)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    add(store_users);

    let store_team_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT tm."userId"
           FROM "DataStoreOwnerTeam" ot
           JOIN "TeamMember" tm ON tm."teamId" = ot."teamId"
           WHERE ot."dataStoreId" = $1 AND ot."projectId" = $3 AND ot."deletedAt" IS NULL
             AND tm."hasAcceptedInvitation" = true AND tm."deletedAt" IS NULL
             AND tm."userId" IS NOT NULL
           LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_RECIPIENTS)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    add(store_team_users);

    if let Some(service_id) = service_id {
        let svc_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "ServiceOwnerUser"
               WHERE "serviceId" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
                 AND "userId" IS NOT NULL
               LIMIT $2"#,
        )
        .bind(service_id)
        .bind(MAX_RECIPIENTS)
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        add(svc_users);

        let svc_team_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."userId"
               FROM "ServiceOwnerTeam" ot
               JOIN "TeamMember" tm ON tm."teamId" = ot."teamId"
               WHERE ot."serviceId" = $1 AND ot."projectId" = $3 AND ot."deletedAt" IS NULL
                 AND tm."hasAcceptedInvitation" = true AND tm."deletedAt" IS NULL
                 AND tm."userId" IS NOT NULL
               LIMIT $2"#,
        )
        .bind(service_id)
        .bind(MAX_RECIPIENTS)
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        add(svc_team_users);
    }

    ids.truncate(usize::try_from(MAX_RECIPIENTS).unwrap_or(50));
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "email" FROM "User"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;

    let mut recipients = Vec::new();
    for (id, email) in rows {
        if let Some(email) = email.filter(|e| !e.trim().is_empty()) {
            recipients.push(NoticeRecipient { id, email });
        }
    }
    Ok(recipients)
}

/// A proposal whose change OneUptime AI made without asking, as the owners of its store and of
/// the store's service are owed to hear of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeMadeWithoutAsking {
    /// The project.
    pub project_id: Uuid,
    /// The proposal.
    pub proposal_id: Uuid,
}

/// A proposal as its notice reads it: its title, its plan and what came of it, its store and its
/// issue.
type MadeProposal = (
    Option<String>,
    Option<Value>,
    Option<Value>,
    Option<Uuid>,
    Option<Uuid>,
);

/// What an issue's timeline says of the owners of its store and the store's service once `told` of
/// `owners` were emailed about the change.
fn owners_told_line(told: usize, owners: usize) -> String {
    const OF: &str = "of the store and its service";
    const CHANGE: &str = "the change OneUptime AI made";
    match (told, owners) {
        (0, 0) => format!(
            "No one was emailed about {CHANGE}: neither the store nor its service has an owner."
        ),
        (0, 1) => format!("OneUptime could not email the owner {OF} about {CHANGE}."),
        (0, _) => {
            format!("OneUptime could not email any of the {owners} owners {OF} about {CHANGE}.")
        }
        // Somebody emailed by an earlier run may not be an owner any more.
        (1, 0 | 1) => format!("The owner {OF} was emailed about {CHANGE}."),
        _ if told >= owners => format!("The {told} owners {OF} were emailed about {CHANGE}."),
        _ => {
            let were = if told == 1 { "was" } else { "were" };
            let rest = if owners - told == 1 {
                "the other"
            } else {
                "the others"
            };
            format!("{told} of the {owners} owners {OF} {were} emailed about {CHANGE}. OneUptime could not email {rest}.")
        }
    }
}

#[async_trait]
impl Notice for ChangeMadeWithoutAsking {
    const JOB: &'static str = "DataSecurity:TellOwnersOfAiChange";
    const DOMAIN: JobDomain = JobDomain::DataSecurity;

    /// Emails the owners, unless the change was taken back by now, and says on the issue's
    /// timeline how many were emailed (`DataSecurityContainmentNotice.send`).
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let (pool, project_id) = (&deps.pool, self.project_id);
        let proposal: Option<MadeProposal> = sqlx::query_as(
            r#"SELECT "title", "plan", "result", "dataStoreId", "dataSecurityIssueId"
               FROM "DataSecurityAiProposal"
               WHERE "_id" = $1 AND "status" = 'AppliedWithoutAsking' AND "deletedAt" IS NULL"#,
        )
        .bind(self.proposal_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        let Some((title, plan, result, Some(store_id), issue_id)) = proposal else {
            return Ok(());
        };
        let title = title.unwrap_or_default();
        let (plan, result) = (plan.as_ref(), result.as_ref());
        let change = containment_of_scrub(pool, project_id, store_id, &title, plan, result)
            .await
            .map_err(failed)?;
        let Some(change) = change else {
            return Ok(());
        };
        let recipients = get_recipients(pool, project_id, store_id, change.service_id)
            .await
            .map_err(failed)?;

        let dashboard = DashboardUrl::from_env(&deps.env);
        let ai_url = format!("{}/{project_id}/data-security/ai", dashboard.as_str());
        let issue_url = issue_id.map_or_else(
            || ai_url.clone(),
            |issue_id| issue_link(&dashboard, project_id, issue_id),
        );
        let store_name = &change.store_name;
        let subject = containment_notice_subject(store_name, change.is_secret);
        let markdown =
            build_containment_notice_markdown(store_name, &change.content, &issue_url, &ai_url);
        let message = SafeHtml::new().markdown(markdown.as_str());
        for NoticeRecipient { id, email } in &recipients {
            let envelope = simple_message(&subject, &message);
            telling.email_person(project_id, *id, email, envelope).await;
        }

        let Some(issue_id) = issue_id.filter(|_| telling.is_over()) else {
            return Ok(());
        };
        let line = owners_told_line(telling.people_told().await?, recipients.len());
        let service = Arc::clone(&deps.service);
        let write = async move {
            let line = IssueLine {
                event_type: "OwnersNotified",
                color: BLUE_500,
                markdown: &line,
            };
            write_issue_line(&service, project_id, issue_id, line, None).await;
            Ok(())
        };
        telling.tell(TIMELINE, write).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::owners_told_line;

    #[test]
    fn the_timeline_says_which_owners_have_the_email_and_whom_it_did_not_reach() {
        for (told, owners, line) in [
            (0, 0, "No one was emailed about the change OneUptime AI made: neither the store nor its service has an owner."),
            (0, 1, "OneUptime could not email the owner of the store and its service about the change OneUptime AI made."),
            (0, 3, "OneUptime could not email any of the 3 owners of the store and its service about the change OneUptime AI made."),
            (1, 1, "The owner of the store and its service was emailed about the change OneUptime AI made."),
            (3, 3, "The 3 owners of the store and its service were emailed about the change OneUptime AI made."),
            (1, 3, "1 of the 3 owners of the store and its service was emailed about the change OneUptime AI made. OneUptime could not email the others."),
            (2, 3, "2 of the 3 owners of the store and its service were emailed about the change OneUptime AI made. OneUptime could not email the other."),
            // An owner was emailed, and is none any more.
            (1, 0, "The owner of the store and its service was emailed about the change OneUptime AI made."),
            (3, 2, "The 3 owners of the store and its service were emailed about the change OneUptime AI made."),
        ] {
            assert_eq!(owners_told_line(told, owners), line, "{told} of {owners}");
        }
    }
}
