//! "Merged, not applied" (Node's `DataSecurityFixNotAppliedNotice.ts`, #10368, at `9d77202ce4e`):
//! a fix in infrastructure code that did not take, told once by email to the stores' owners and
//! the pull request's author, and recorded on each issue's timeline and its store's.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use ou_db_pg::PgService;
use ou_markdown::email::render_email_markdown;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Map};
use sqlx::PgPool;
use uuid::Uuid;

use super::checks::DATA_SECURITY_CHECKS;
use super::feed::{issue_link, ORANGE_500};
use super::integrations::{owners_to_notify, StoreOwner};
use super::issue_resolutions::{note_on_issues, ResolutionFix};
use super::resolution::describe_pull_request;

/// The most people one notice goes to (`MAX_NOT_APPLIED_RECIPIENTS`).
pub const MAX_NOT_APPLIED_RECIPIENTS: usize = 50;

/// The most stores one email lists; the rest are counted (`MAX_NOT_APPLIED_STORES_LISTED`).
pub const MAX_NOT_APPLIED_STORES_LISTED: usize = 20;

/// One open issue whose fix was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAppliedIssue {
    pub issue_id: Uuid,
    pub data_store_id: Uuid,
    pub check_id: String,
}

/// One store the fix has not reached, as an email lists it (`NotAppliedStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAppliedStore {
    pub issue_id: Uuid,
    pub data_store_id: Uuid,
    pub store_name: String,
    pub check_title: String,
    pub issue_link: String,
}

/// Email transport used by [`send_fix_not_applied_notice`], abstracting over
/// [`ChannelDispatcher`] so tests can verify exact emails sent without SMTP.
#[async_trait]
pub trait FixNoticeEmailSender: Send + Sync + std::fmt::Debug {
    async fn send_fix_notice_email(
        &self,
        to_email: &str,
        subject: &str,
        html_message: &str,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), String>;
}

/// Live email sender backed by [`ChannelDispatcher`].
#[derive(Debug)]
pub struct ChannelDispatcherFixEmailSender {
    dispatcher: ChannelDispatcher,
}

impl ChannelDispatcherFixEmailSender {
    pub fn new(dispatcher: ChannelDispatcher) -> Self {
        Self { dispatcher }
    }
}

#[async_trait]
impl FixNoticeEmailSender for ChannelDispatcherFixEmailSender {
    async fn send_fix_notice_email(
        &self,
        to_email: &str,
        subject: &str,
        html_message: &str,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), String> {
        let vars = Map::from_iter([
            ("subject".to_string(), json!(subject)),
            ("message".to_string(), json!(html_message)),
        ]);
        let envelope = EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let outcome = self
            .dispatcher
            .send_email(to_email, envelope, &about, None)
            .await;
        if outcome.sent {
            Ok(())
        } else {
            Err(outcome.status_message)
        }
    }
}

/// Subject line of the "merged, not applied" email (`getFixNotAppliedSubject`).
pub fn get_fix_not_applied_subject(fix: &ResolutionFix) -> String {
    match fix.number.filter(|n| *n > 0) {
        Some(number) => {
            format!("Data Security: pull request #{number} merged, but its change was not applied")
        }
        None => "Data Security: a fix merged, but its change was not applied".to_string(),
    }
}

/// Markdown body of the "merged, not applied" email (`buildFixNotAppliedMarkdown`).
pub fn build_fix_not_applied_markdown(
    fix: &ResolutionFix,
    stores: &[NotAppliedStore],
    more_count: usize,
) -> MarkdownText {
    let fix_map = fix.to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let lines: Vec<MarkdownText> = stores
        .iter()
        .take(MAX_NOT_APPLIED_STORES_LISTED)
        .map(|store| {
            FeedMarkdown::template(
                &["**", "**: ", ". [Open the issue](", ")"],
                &[
                    MarkdownArg::Text(&store.store_name),
                    MarkdownArg::Text(&store.check_title),
                    MarkdownArg::Text(&store.issue_link),
                ],
            )
        })
        .collect();
    let line_args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&line_args, None);
    let more = more_count + stores.len().saturating_sub(MAX_NOT_APPLIED_STORES_LISTED);

    let intro = if stores.len() == 1 {
        FeedMarkdown::template(
            &[
                "",
                " merged a day ago to fix the store below, but when its configuration was read again it still fails the check:",
            ],
            &[MarkdownArg::Markdown(&pr)],
        )
    } else {
        FeedMarkdown::template(
            &[
                "",
                " merged a day ago to fix the stores below, but when their configuration was read again they still fail their check:",
            ],
            &[MarkdownArg::Markdown(&pr)],
        )
    };
    let more_line = (more > 0).then(|| {
        let count_str = more.to_string();
        FeedMarkdown::template(
            &[
                "And ",
                if more == 1 {
                    " more store the pull request is for."
                } else {
                    " more stores the pull request is for."
                },
            ],
            &[MarkdownArg::Text(&count_str)],
        )
    });
    let closing = FeedMarkdown::template(
        &["An apply is usually what is missing: run the change through your apply (terraform apply, or your pipeline's apply step). Each issue resolves once its store is read again - within the hour of a change CloudTrail records on AWS, otherwise daily - or press Check Now on the store to read it at once."],
        &[],
    );

    let mut parts = vec![MarkdownArg::Markdown(&intro), MarkdownArg::Markdown(&list)];
    if let Some(more_line) = &more_line {
        parts.push(MarkdownArg::Markdown(more_line));
    }
    parts.push(MarkdownArg::Markdown(&closing));
    FeedMarkdown::join(&parts, "\n\n")
}

/// Timeline line saying who was emailed (`describeNotAppliedLine`).
pub fn describe_not_applied_line(fix: &ResolutionFix, emailed: usize) -> MarkdownText {
    let fix_map = fix.to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let count_str = emailed.to_string();
    let told = match emailed {
        0 => FeedMarkdown::template(
            &["Nobody was emailed: the store has no owner, and nobody asked for the pull request."],
            &[],
        ),
        1 => FeedMarkdown::template(
            &["1 person was emailed: the store's owners and the pull request's author."],
            &[],
        ),
        _ => FeedMarkdown::template(
            &["", " people were emailed: the store's owners and the pull request's author."],
            &[MarkdownArg::Text(&count_str)],
        ),
    };
    FeedMarkdown::template(
        &[
            "Merged, not applied: ",
            " merged a day ago, but the store still fails this check when read again. An apply is usually what is missing. ",
            "",
        ],
        &[MarkdownArg::Markdown(&pr), MarkdownArg::Markdown(&told)],
    )
}

async fn read_stores(
    pool: &PgPool,
    dashboard: &DashboardUrl,
    project_id: Uuid,
    issues: &[NotAppliedIssue],
) -> Result<Vec<NotAppliedStore>, sqlx::Error> {
    if issues.is_empty() {
        return Ok(Vec::new());
    }
    let store_ids: Vec<Uuid> = issues.iter().map(|i| i.data_store_id).collect();
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&store_ids)
    .fetch_all(pool)
    .await?;
    let names: HashMap<Uuid, String> = rows
        .into_iter()
        .map(|(id, name)| (id, name.unwrap_or_default()))
        .collect();

    Ok(issues
        .iter()
        .map(|issue| {
            let store_name = names
                .get(&issue.data_store_id)
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| "A store".to_string());
            let check_title = DATA_SECURITY_CHECKS
                .iter()
                .find(|check| check.id == issue.check_id)
                .map_or("Its check fails", |check| check.title)
                .to_string();
            NotAppliedStore {
                issue_id: issue.issue_id,
                data_store_id: issue.data_store_id,
                store_name,
                check_title,
                issue_link: issue_link(dashboard, project_id, issue.issue_id),
            }
        })
        .collect())
}

/// Emails the stores' owners and the pull request's author, and notes it on each issue's timeline
/// and its store's (`DataSecurityFixNotAppliedNotice.send`). Never fails.
#[allow(clippy::too_many_arguments)]
pub async fn send_fix_not_applied_notice(
    pool: &PgPool,
    service: &PgService,
    dashboard: &DashboardUrl,
    email_sender: Option<&dyn FixNoticeEmailSender>,
    project_id: Uuid,
    fix: &ResolutionFix,
    issues: &[NotAppliedIssue],
    author_user_id: Option<Uuid>,
) -> usize {
    let mut emailed = 0usize;

    let send_result: Result<(), String> = async {
        let stores = read_stores(pool, dashboard, project_id, issues)
            .await
            .map_err(|e| e.to_string())?;
        let mut by_recipient: BTreeMap<Uuid, (StoreOwner, Vec<NotAppliedStore>)> = BTreeMap::new();

        for store in &stores {
            let owners = owners_to_notify(pool, project_id, store.data_store_id)
                .await
                .map_err(|e| e.to_string())?;
            for owner in owners {
                by_recipient
                    .entry(owner.id)
                    .or_insert_with(|| (owner, Vec::new()))
                    .1
                    .push(store.clone());
            }
        }

        if let Some(author_id) = author_user_id {
            let author: Option<(Uuid, Option<String>)> = sqlx::query_as(
                r#"SELECT "_id", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(author_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;
            if let Some((id, Some(email))) = author {
                if !email.is_empty() {
                    // The author hears of every store: they asked for the whole fix.
                    by_recipient.insert(id, (StoreOwner { id, email }, stores.clone()));
                }
            }
        }

        let subject = get_fix_not_applied_subject(fix);
        for (owner, recipient_stores) in by_recipient.into_values().take(MAX_NOT_APPLIED_RECIPIENTS)
        {
            if owner.email.is_empty() {
                continue;
            }
            let markdown = build_fix_not_applied_markdown(fix, &recipient_stores, 0);
            let html_message = render_email_markdown(markdown.as_str());
            emailed += 1;
            if let Some(sender) = email_sender {
                if let Err(error) = sender
                    .send_fix_notice_email(
                        &owner.email,
                        &subject,
                        &html_message,
                        project_id,
                        owner.id,
                    )
                    .await
                {
                    tracing::error!(
                        "DataSecurity: could not email {} about a merged fix that was not applied: {error}",
                        owner.email
                    );
                }
            }
        }
        Ok(())
    }
    .await;

    if let Err(error) = send_result {
        tracing::error!(
            "DataSecurity: could not email the owners about a merged fix that was not applied: {error}"
        );
    }

    let issue_ids: Vec<Uuid> = issues.iter().map(|i| i.issue_id).collect();
    let line = describe_not_applied_line(fix, emailed);
    note_on_issues(
        pool,
        service,
        project_id,
        &issue_ids,
        "FixNotApplied",
        Some("IssueFixNotApplied"),
        ORANGE_500,
        line.as_str(),
        None,
    )
    .await;

    emailed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_fix() -> ResolutionFix {
        ResolutionFix {
            pull_request_id: Uuid::nil().to_string(),
            task_id: None,
            number: Some(57),
            url: Some("https://github.com/acme/infra/pull/57".to_string()),
            repository: Some("acme/infra".to_string()),
            merged_at: None,
            version: None,
            commit_sha: None,
            deployed_at: None,
        }
    }

    #[test]
    fn formats_subject_markdown_and_timeline_as_node_does() {
        let fix = sample_fix();
        assert_eq!(
            get_fix_not_applied_subject(&fix),
            "Data Security: pull request #57 merged, but its change was not applied"
        );
        let store = NotAppliedStore {
            issue_id: Uuid::nil(),
            data_store_id: Uuid::nil(),
            store_name: "orders *prod*".to_string(),
            check_title: "Anyone on the internet can read it".to_string(),
            issue_link: "https://oneuptime.com/dashboard/p/data-security/issues/i".to_string(),
        };
        let md = build_fix_not_applied_markdown(&fix, &[store], 0);
        assert!(md
            .as_str()
            .contains("pull request [#57](https://github.com/acme/infra/pull/57) merged a day ago to fix the store below"));
        assert!(md
            .as_str()
            .contains("**orders \\*prod\\***: Anyone on the internet can read it."));

        assert_eq!(
            describe_not_applied_line(&fix, 0).as_str(),
            "Merged, not applied: pull request [#57](https://github.com/acme/infra/pull/57) merged a day ago, but the store still fails this check when read again. An apply is usually what is missing. Nobody was emailed: the store has no owner, and nobody asked for the pull request."
        );
        assert_eq!(
            describe_not_applied_line(&fix, 2).as_str(),
            "Merged, not applied: pull request [#57](https://github.com/acme/infra/pull/57) merged a day ago, but the store still fails this check when read again. An apply is usually what is missing. 2 people were emailed: the store's owners and the pull request's author."
        );
    }
}
