//! "Merged, not applied" (Node's `DataSecurityFixNotAppliedNotice.ts`, #10368, at `9d77202ce4e`):
//! a fix in infrastructure code that did not take, told once by email to the stores' owners and
//! the pull request's author, and recorded on each issue's timeline and its store's. They are
//! owed it ([`FixNotApplied`]) from the moment the watch of the fix notes that they are told.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_markdown::email::render_email_markdown;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_workers::catalog::JobDomain;
use ou_workers::cron::HandlerError;
use ou_workers::executors::support::{failed, ExecutorDeps};
use ou_workers::owed_notices::{simple_message, Notice, Telling, TIMELINE};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::ai::reader::{member_props, readable_data_stores};
use super::checks::DATA_SECURITY_CHECKS;
use super::feed::{issue_link, ORANGE_500};
use super::fix_verification::store_configuration_watch::{standing_of, IssueStanding};
use super::integrations::{owners_to_notify, StoreOwner};
use super::issue_resolutions::{note_on_issues, ResolutionFix};
use super::resolution::describe_pull_request;

/// The most people one notice goes to (`MAX_NOT_APPLIED_RECIPIENTS`).
pub const MAX_NOT_APPLIED_RECIPIENTS: usize = 50;

/// The most stores one email lists; the rest are counted (`MAX_NOT_APPLIED_STORES_LISTED`).
pub const MAX_NOT_APPLIED_STORES_LISTED: usize = 20;

/// One open issue whose fix was not applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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

/// Timeline line saying who was emailed (`describeNotAppliedLine`), with `has_readers` when there
/// was somebody to email.
fn describe_not_applied_line(
    fix: &ResolutionFix,
    has_readers: bool,
    emailed: usize,
) -> MarkdownText {
    let fix_map = fix.to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let count_str = emailed.to_string();
    let told = match emailed {
        0 if has_readers => FeedMarkdown::template(
            &["The email to the store's owners and the pull request's author could not be sent."],
            &[],
        ),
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

/// A merged fix whose change was not applied, as the owners of its stores and the pull request's
/// author are owed to hear of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixNotApplied {
    /// The project.
    pub project_id: Uuid,
    /// The fix.
    pub fix: ResolutionFix,
    /// When its pull request merged.
    pub merged_at: DateTime<Utc>,
    /// The issues whose stores still failed their check a day after that.
    pub issues: Vec<NotAppliedIssue>,
    /// Who asked for the pull request.
    pub author_user_id: Option<Uuid>,
}

/// An issue as it is by now: its id, its status, how and when it was resolved, and when its
/// store's configuration was read last.
type IssueNow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

impl FixNotApplied {
    /// The issues that the change has not reached by now either.
    async fn still_open(&self, pool: &PgPool) -> Result<Vec<NotAppliedIssue>, sqlx::Error> {
        let ids: Vec<Uuid> = self.issues.iter().map(|issue| issue.issue_id).collect();
        let now: Vec<IssueNow> = sqlx::query_as(
            r#"SELECT issue."_id", issue."status", issue."resolution", issue."resolvedAt",
                      store."configurationReadAt"
               FROM "DataSecurityIssue" issue
               LEFT JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
               WHERE issue."projectId" = $1 AND issue."_id" = ANY($2) AND issue."deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(&ids)
        .fetch_all(pool)
        .await?;
        let is_open = |issue: &&NotAppliedIssue| {
            now.iter()
                .any(|(id, status, resolution, resolved_at, read_at)| {
                    let status = status.as_deref().unwrap_or_default();
                    let resolution = resolution.as_deref();
                    let standing =
                        standing_of(status, resolution, *resolved_at, *read_at, self.merged_at);
                    *id == issue.issue_id && standing == IssueStanding::Open
                })
        };
        Ok(self.issues.iter().filter(is_open).cloned().collect())
    }

    /// Who is to hear of `stores`: the owners of each, and the author for those they are a member
    /// of the project and may read.
    async fn readers(
        &self,
        deps: &ExecutorDeps,
        stores: &[NotAppliedStore],
    ) -> Result<Vec<(StoreOwner, Vec<NotAppliedStore>)>, sqlx::Error> {
        let pool = &deps.pool;
        let mut readers: BTreeMap<Uuid, (StoreOwner, Vec<NotAppliedStore>)> = BTreeMap::new();
        for store in stores {
            for owner in owners_to_notify(pool, self.project_id, store.data_store_id).await? {
                readers
                    .entry(owner.id)
                    .or_insert_with(|| (owner, Vec::new()))
                    .1
                    .push(store.clone());
            }
        }
        if let Some(author_id) = self.author_user_id {
            if let Some(props) = member_props(deps, self.project_id, author_id).await {
                let mut seen_ids = HashSet::new();
                let store_ids: Vec<Uuid> = stores
                    .iter()
                    .map(|store| store.data_store_id)
                    .filter(|id| seen_ids.insert(*id))
                    .collect();
                let readable =
                    readable_data_stores(&deps.service, self.project_id, &store_ids, &props).await;
                let author_stores: Vec<NotAppliedStore> = stores
                    .iter()
                    .filter(|store| readable.contains(&store.data_store_id))
                    .cloned()
                    .collect();
                if !author_stores.is_empty() {
                    let author: Option<(Uuid, Option<String>)> = sqlx::query_as(
                        r#"SELECT "_id", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(author_id)
                    .fetch_optional(pool)
                    .await?;
                    if let Some((id, Some(email))) = author {
                        match readers.get_mut(&id) {
                            Some((_, owned)) => {
                                let owned_ids: HashSet<Uuid> =
                                    owned.iter().map(|store| store.issue_id).collect();
                                let allowed: HashSet<Uuid> =
                                    author_stores.iter().map(|store| store.issue_id).collect();
                                *owned = stores
                                    .iter()
                                    .filter(|store| {
                                        owned_ids.contains(&store.issue_id)
                                            || allowed.contains(&store.issue_id)
                                    })
                                    .cloned()
                                    .collect();
                            }
                            None => {
                                readers.insert(id, (StoreOwner { id, email }, author_stores));
                            }
                        }
                    }
                }
            }
        }
        Ok(readers
            .into_values()
            .filter(|(reader, _)| !reader.email.is_empty())
            .take(MAX_NOT_APPLIED_RECIPIENTS)
            .collect())
    }
}

#[async_trait]
impl Notice for FixNotApplied {
    const JOB: &'static str = "DataSecurity:TellOwnersOfFixNotApplied";
    const DOMAIN: JobDomain = JobDomain::DataSecurity;

    /// Emails the stores' owners and the pull request's author, and notes it on each issue's
    /// timeline and its store's (`DataSecurityFixNotAppliedNotice.send`). A store that the change
    /// reached by now is left out.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let (pool, project_id) = (&deps.pool, self.project_id);
        let issues = self.still_open(pool).await.map_err(failed)?;
        if issues.is_empty() {
            return Ok(());
        }
        let dashboard = DashboardUrl::from_env(&deps.env);
        let stores = read_stores(pool, &dashboard, project_id, &issues)
            .await
            .map_err(failed)?;
        let readers = self.readers(deps, &stores).await.map_err(failed)?;
        let subject = get_fix_not_applied_subject(&self.fix);
        for (StoreOwner { id, email }, stores) in &readers {
            let markdown = build_fix_not_applied_markdown(&self.fix, stores, 0);
            let envelope = simple_message(&subject, &render_email_markdown(markdown.as_str()));
            telling.email_person(project_id, *id, email, envelope).await;
        }
        if !telling.is_over() {
            return Ok(());
        }
        let emailed = telling.people_told().await?;
        let line = describe_not_applied_line(&self.fix, !readers.is_empty(), emailed);
        let issue_ids: Vec<Uuid> = issues.iter().map(|issue| issue.issue_id).collect();
        let (pool, service) = (pool.clone(), Arc::clone(&deps.service));
        let write = async move {
            note_on_issues(
                &pool,
                &service,
                project_id,
                &issue_ids,
                "FixNotApplied",
                Some("IssueFixNotApplied"),
                ORANGE_500,
                line.as_str(),
                None,
            )
            .await;
            Ok(())
        };
        telling.tell(TIMELINE, write).await;
        Ok(())
    }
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
            describe_not_applied_line(&fix, false, 0).as_str(),
            "Merged, not applied: pull request [#57](https://github.com/acme/infra/pull/57) merged a day ago, but the store still fails this check when read again. An apply is usually what is missing. Nobody was emailed: the store has no owner, and nobody asked for the pull request."
        );
        assert_eq!(
            describe_not_applied_line(&fix, true, 2).as_str(),
            "Merged, not applied: pull request [#57](https://github.com/acme/infra/pull/57) merged a day ago, but the store still fails this check when read again. An apply is usually what is missing. 2 people were emailed: the store's owners and the pull request's author."
        );
    }
}
