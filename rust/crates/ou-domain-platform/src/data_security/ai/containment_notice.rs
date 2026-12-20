//! Containment email notice when OneUptime AI hides sensitive data without asking (Node's
//! `Server/Utils/DataSecurity/DataSecurityContainmentNotice.ts` at `9d77202ce4e`).

use crate::data_security::feed::{issue_link, write_issue_line, IssueLine, BLUE_500};
use ou_markdown::email::render_email_markdown;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Map};
use sqlx::PgPool;
use std::collections::HashSet;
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

/// One recipient of a containment notice email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeRecipient {
    pub id: Uuid,
    pub email: String,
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
/// service (direct users + team members), deduplicated (`getRecipients`).
pub async fn get_recipients(
    pool: &PgPool,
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
           WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL AND "userId" IS NOT NULL
           LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_RECIPIENTS)
    .fetch_all(pool)
    .await?;
    add(store_users);

    let store_team_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT tm."userId"
           FROM "DataStoreOwnerTeam" ot
           JOIN "TeamMember" tm ON tm."teamId" = ot."teamId"
           WHERE ot."dataStoreId" = $1 AND ot."deletedAt" IS NULL
             AND tm."hasAcceptedInvitation" = true AND tm."deletedAt" IS NULL
             AND tm."userId" IS NOT NULL
           LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_RECIPIENTS)
    .fetch_all(pool)
    .await?;
    add(store_team_users);

    if let Some(service_id) = service_id {
        let svc_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "ServiceOwnerUser"
               WHERE "serviceId" = $1 AND "deletedAt" IS NULL AND "userId" IS NOT NULL
               LIMIT $2"#,
        )
        .bind(service_id)
        .bind(MAX_RECIPIENTS)
        .fetch_all(pool)
        .await?;
        add(svc_users);

        let svc_team_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."userId"
               FROM "ServiceOwnerTeam" ot
               JOIN "TeamMember" tm ON tm."teamId" = ot."teamId"
               WHERE ot."serviceId" = $1 AND ot."deletedAt" IS NULL
                 AND tm."hasAcceptedInvitation" = true AND tm."deletedAt" IS NULL
                 AND tm."userId" IS NOT NULL
               LIMIT $2"#,
        )
        .bind(service_id)
        .bind(MAX_RECIPIENTS)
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

/// Emails the store's and service's owners about an autonomous containment change and writes an
/// `OwnersNotified` feed item on the issue (`DataSecurityContainmentNotice.send`). Never fails.
#[allow(clippy::too_many_arguments)]
pub async fn send_containment_notice(
    deps: &ExecutorDeps,
    project_id: Uuid,
    data_store_id: Uuid,
    data_store_name: &str,
    service_id: Option<Uuid>,
    data_security_issue_id: Option<Uuid>,
    is_secret: bool,
    content: &ContainmentNoticeContent,
) -> usize {
    let recipients = match get_recipients(&deps.pool, data_store_id, service_id).await {
        Ok(recipients) => recipients,
        Err(error) => {
            tracing::error!(
                %project_id,
                %data_store_id,
                %error,
                "DataSecurity: could not read containment notice recipients"
            );
            return 0;
        }
    };
    if recipients.is_empty() {
        if let Some(issue_id) = data_security_issue_id {
            write_issue_line(
                &deps.service,
                project_id,
                issue_id,
                IssueLine {
                    event_type: "OwnersNotified",
                    color: BLUE_500,
                    markdown: "No one was emailed about the change OneUptime AI made: neither the store nor its service has an owner.",
                },
                None,
            )
            .await;
        }
        return 0;
    }

    let dashboard = DashboardUrl::from_env(&deps.env);
    let ai_url = format!("{}/{project_id}/data-security/ai", dashboard.as_str());
    let issue_url = match data_security_issue_id {
        Some(issue_id) => issue_link(&dashboard, project_id, issue_id),
        None => ai_url.clone(),
    };
    let subject = containment_notice_subject(data_store_name, is_secret);
    let markdown = build_containment_notice_markdown(data_store_name, content, &issue_url, &ai_url);
    let message = render_email_markdown(markdown.as_str());
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);

    let mut emailed = 0usize;
    for recipient in &recipients {
        let vars = Map::from_iter([
            ("subject".to_string(), json!(subject)),
            ("message".to_string(), json!(message)),
        ]);
        let envelope = EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(recipient.id),
            ..NotificationAbout::default()
        };
        let outcome = dispatcher
            .send_email(&recipient.email, envelope, &about, None)
            .await;
        if outcome.sent {
            emailed += 1;
        } else {
            tracing::error!(
                %project_id,
                %data_store_id,
                "DataSecurity: containment notice email failed: {}",
                outcome.status_message
            );
        }
    }

    if emailed > 0 {
        if let Some(issue_id) = data_security_issue_id {
            let line = if emailed == 1 {
                "The owner of the store and its service was emailed about the change OneUptime AI made.".to_string()
            } else {
                format!(
                    "The {emailed} owners of the store and its service were emailed about the change OneUptime AI made."
                )
            };
            write_issue_line(
                &deps.service,
                project_id,
                issue_id,
                IssueLine {
                    event_type: "OwnersNotified",
                    color: BLUE_500,
                    markdown: &line,
                },
                None,
            )
            .await;
        }
    }
    emailed
}
