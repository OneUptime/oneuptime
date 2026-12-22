//! The owners' email, with OneUptime AI's analysis in it (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityOwnerNotice.ts` at `9d77202ce4e`).
//!
//! While OneUptime AI works on new Data Security issues on its own, a store's owners' email about
//! its new issues is held ([`crate::data_security::integrations::on_issues_opened`]) until the
//! analysis is there, so the first thing an owner reads says whether the issue is real and the
//! shortest way to fixed:
//!
//! - it waits for OneUptime AI's work on each issue still open - the engine's record of it,
//!   written whatever came of it - a minute at a time, and at most [`OWNER_NOTICE_MAX_WAIT`]
//!   since the issues opened: then it goes with what there is. An issue no longer open is no
//!   longer news, and is left out;
//! - under each issue the analysis wrote, two lines: the verdict (and why), and the shortest
//!   path - each only when the owner may read what it rests on ([`super::reader`], with the
//!   owner's own permissions), so the email never tells an owner what the issue's page would
//!   not;
//! - with the project's AI off by the time it goes, it goes as it always did, with no analysis in
//!   it.

use super::analysis::{read_stored, StoredAnalysis};
use super::facts::{AnalysisView, Part};
use super::reader::{member_props, read_issue, view_for};
use crate::data_security::integrations::{
    is_automatic_ai_on, notify_owners, OpenedOnStore, OwnerNoticeAnalysisLines, StoreOwner,
};
use crate::data_security::jobs::{queue_owner_notice, HeldOwnerNotice, OWNER_NOTICE_MAX_WAIT};
use crate::data_security::reconciler::status;
use crate::data_security::risk::{Sensitivity, Severity};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_workers::executors::support::ExecutorDeps;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What came of a held notice (`HeldOwnerNoticeOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeOutcome {
    /// The email went, to this many owners.
    Sent {
        /// How many emails went.
        emailed: usize,
    },
    /// It waits a minute more for OneUptime AI's work.
    Waiting,
    /// Nothing to send: its issues are no longer open, or its store is gone.
    Nothing,
}

/// An issue of a held notice, as its email names it.
#[derive(Debug)]
struct NoticeIssue {
    id: Uuid,
    title: Option<String>,
    check_id: Option<String>,
    severity: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for NoticeIssue {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            title: row.try_get("title")?,
            check_id: row.try_get("checkId")?,
            severity: row.try_get("severity")?,
        })
    }
}

/// The store of a held notice, as its email names it.
#[derive(Debug)]
struct NoticeStore {
    id: Uuid,
    name: Option<String>,
    store_key: Option<String>,
    sensitivity: Option<String>,
    sensitivity_override: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for NoticeStore {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            store_key: row.try_get("storeKey")?,
            sensitivity: row.try_get("sensitivity")?,
            sensitivity_override: row.try_get("sensitivityOverride")?,
        })
    }
}

/// `DataSecurityOwnerNotice.send`: the held email, sent once OneUptime AI's work on its issues is
/// done - or waiting a minute more for it.
pub async fn send(
    deps: &ExecutorDeps,
    notice: &HeldOwnerNotice,
    now: DateTime<Utc>,
) -> Result<NoticeOutcome, sqlx::Error> {
    let pool = &deps.pool;
    let issues: Vec<NoticeIssue> = sqlx::query_as(
        r#"SELECT "_id", "title", "checkId", "severity"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "_id" = ANY($3)
             AND "status" = $4 AND "deletedAt" IS NULL
           ORDER BY "_id" ASC
           LIMIT $5"#,
    )
    .bind(notice.project_id)
    .bind(notice.data_store_id)
    .bind(&notice.issue_ids)
    .bind(status::OPEN)
    .bind(i64::try_from(notice.issue_ids.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    if issues.is_empty() {
        return Ok(NoticeOutcome::Nothing);
    }
    let is_ai_working = is_automatic_ai_on(pool, notice.project_id).await;
    let waited_for = now.signed_duration_since(notice.opened_at);
    let max_wait =
        chrono::Duration::from_std(OWNER_NOTICE_MAX_WAIT).unwrap_or(chrono::Duration::MAX);
    if is_ai_working
        && waited_for < max_wait
        && is_any_still_worked_on(pool, notice, &issues).await?
        && queue_owner_notice(
            pool,
            &HeldOwnerNotice {
                attempt: notice.attempt.saturating_add(1),
                ..notice.clone()
            },
        )
        .await
    {
        return Ok(NoticeOutcome::Waiting);
    }
    let store: Option<NoticeStore> = sqlx::query_as(
        r#"SELECT "_id", "name", "storeKey", "sensitivity", "sensitivityOverride"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(notice.data_store_id)
    .bind(notice.project_id)
    .fetch_optional(pool)
    .await?;
    let Some(store) = store else {
        return Ok(NoticeOutcome::Nothing);
    };
    let sensitivity = [&store.sensitivity_override, &store.sensitivity]
        .into_iter()
        .flatten()
        .find(|level| !level.is_empty())
        .and_then(|level| Sensitivity::parse(level))
        .unwrap_or(Sensitivity::Public);
    let opened: Vec<OpenedOnStore> = issues
        .into_iter()
        .map(|issue| OpenedOnStore {
            issue_id: issue.id,
            check_id: issue.check_id.unwrap_or_default(),
            title: issue.title.unwrap_or_default(),
            severity: issue
                .severity
                .as_deref()
                .and_then(Severity::parse)
                .unwrap_or(Severity::Low),
            data_store_id: store.id,
            data_store_name: store.name.clone().unwrap_or_default(),
            data_store_key: store.store_key.clone().unwrap_or_default(),
            sensitivity,
            cloud_resource_id: None,
            database_server_id: None,
            service_id: None,
        })
        .collect();
    let emailed = if is_ai_working {
        let mut lines = OwnerAnalysisLines::new(deps, notice.project_id, store.id);
        notify_owners(deps, notice.project_id, &opened, true, Some(&mut lines)).await
    } else {
        notify_owners(deps, notice.project_id, &opened, false, None).await
    };
    Ok(NoticeOutcome::Sent { emailed })
}

/// `isAnyStillWorkedOn`: whether OneUptime AI's work on any of the issues is still to come - the
/// engine records each evaluation of an issue, whatever came of it, so an issue with no record
/// since the issues opened is still waited for.
async fn is_any_still_worked_on(
    pool: &PgPool,
    notice: &HeldOwnerNotice,
    issues: &[NoticeIssue],
) -> Result<bool, sqlx::Error> {
    let ids: Vec<Uuid> = issues.iter().map(|issue| issue.id).collect();
    let done: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "dataSecurityIssueId" FROM "DataSecurityAiDecision"
           WHERE "projectId" = $1 AND "dataSecurityIssueId" = ANY($2)
             AND "createdAt" >= $3 AND "deletedAt" IS NULL
           ORDER BY "_id" ASC
           LIMIT $4"#,
    )
    .bind(notice.project_id)
    .bind(&ids)
    .bind(notice.opened_at)
    .bind(i64::try_from(ids.len().saturating_mul(4)).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    let done: HashSet<Uuid> = done.into_iter().collect();
    Ok(ids.iter().any(|id| !done.contains(id)))
}

/// Each owner's lines for each issue (`analysisLinesFor`): the analysis the issue keeps, as the
/// owner may read it - none when they may not read the issue, or nothing of the analysis they may
/// read. Each issue's analysis, and each owner's permissions, are read once.
#[derive(Debug)]
pub struct OwnerAnalysisLines<'a> {
    deps: &'a ExecutorDeps,
    project_id: Uuid,
    data_store_id: Uuid,
    stored: HashMap<Uuid, Option<StoredAnalysis>>,
    props_of: HashMap<Uuid, Option<InteractionProps>>,
}

impl<'a> OwnerAnalysisLines<'a> {
    /// The lines of the issues of `data_store_id`.
    pub fn new(deps: &'a ExecutorDeps, project_id: Uuid, data_store_id: Uuid) -> Self {
        Self {
            deps,
            project_id,
            data_store_id,
            stored: HashMap::new(),
            props_of: HashMap::new(),
        }
    }
}

#[async_trait]
impl OwnerNoticeAnalysisLines for OwnerAnalysisLines<'_> {
    async fn lines(&mut self, owner: &StoreOwner, issue: &OpenedOnStore) -> Vec<MarkdownText> {
        if !self.stored.contains_key(&issue.issue_id) {
            match read_stored(&self.deps.pool, self.project_id, issue.issue_id).await {
                Ok(stored) => {
                    self.stored.insert(issue.issue_id, stored);
                }
                Err(error) => {
                    tracing::error!("DataSecurity AI: could not read the analysis of issue {} for its owners' email: {error}", issue.issue_id);
                    return Vec::new();
                }
            }
        }
        let Some(Some(analysis)) = self.stored.get(&issue.issue_id).cloned() else {
            return Vec::new();
        };
        if !self.props_of.contains_key(&owner.id) {
            let props = member_props(self.deps, self.project_id, owner.id).await;
            self.props_of.insert(owner.id, props);
        }
        let Some(Some(props)) = self.props_of.get(&owner.id).cloned() else {
            return Vec::new();
        };
        // The owner reads the issue first: one they may not read adds nothing.
        if read_issue(&self.deps.service, self.project_id, issue.issue_id, &props)
            .await
            .is_none()
        {
            return Vec::new();
        }
        let view = view_for(
            &self.deps.service,
            self.project_id,
            Some(self.data_store_id),
            &analysis,
            &props,
        )
        .await;
        owner_notice_analysis_lines(&view)
    }
}

/// `getOwnerNoticeAnalysisLines`: the two lines an owner's email carries of an issue's analysis -
/// the verdict, with why when they may read it, and the shortest path when they may read it.
/// OneUptime AI's words go in as text, never as Markdown.
pub fn owner_notice_analysis_lines(view: &AnalysisView) -> Vec<MarkdownText> {
    let verdict = view.verdict.title();
    let mut lines = vec![match view.lines.get(&Part::Reason) {
        Some(reason) => FeedMarkdown::template(
            &["OneUptime AI: **", "**. ", ""],
            &[MarkdownArg::Text(verdict), MarkdownArg::Text(&reason.text)],
        ),
        None => FeedMarkdown::template(&["OneUptime AI: **", "**."], &[MarkdownArg::Text(verdict)]),
    }];
    if let Some(path) = view.lines.get(&Part::Path) {
        lines.push(FeedMarkdown::template(
            &["Shortest path to fixed: ", ""],
            &[MarkdownArg::Text(&path.text)],
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::ai::facts::{Line, Verdict};
    use std::collections::BTreeMap;

    fn view(lines: &[(Part, &str)]) -> AnalysisView {
        AnalysisView {
            verdict: Verdict::LikelyByDesign,
            language: "en".to_string(),
            lines: lines
                .iter()
                .map(|(part, text)| {
                    (
                        *part,
                        Line {
                            text: (*text).to_string(),
                            facts: vec!["S1".to_string()],
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>(),
            hidden_lines: BTreeMap::new(),
            facts: Vec::new(),
            analyzed_at: None,
        }
    }

    #[test]
    fn an_owner_reads_the_verdict_and_the_shortest_path_as_text() {
        let lines = owner_notice_analysis_lines(&view(&[
            (Part::Reason, "It is the *public* website's images."),
            (Part::Path, "Mark it public by design."),
            (Part::Risk, "Nothing sensitive."),
        ]));
        let lines: Vec<&str> = lines.iter().map(MarkdownText::as_str).collect();
        assert_eq!(
            lines,
            [
                "OneUptime AI: **Likely by design**. It is the \\*public\\* website's images.",
                "Shortest path to fixed: Mark it public by design.",
            ]
        );
        let bare = owner_notice_analysis_lines(&view(&[]));
        assert_eq!(
            bare.iter().map(MarkdownText::as_str).collect::<Vec<_>>(),
            ["OneUptime AI: **Likely by design**."]
        );
    }
}
