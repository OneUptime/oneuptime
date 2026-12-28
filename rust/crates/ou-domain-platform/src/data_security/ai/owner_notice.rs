//! The owners' email, with OneUptime AI's analysis in it (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityOwnerNotice.ts` at `9d77202ce4e`).
//!
//! A store's owners' email about its new issues is a job that is written with them
//! ([`crate::data_security::opened_issues`]). While OneUptime AI works on new Data Security
//! issues on its own, it is held until the analysis is there, so the first thing an owner reads
//! says whether the issue is real and the shortest way to fixed:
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
use crate::data_security::jobs::{HeldOwnerNotice, OWNER_NOTICE_MAX_WAIT};
use crate::data_security::opened_issues::read_open;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_workers::cron::WorkerJobContext;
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

/// `DataSecurityOwnerNotice.send`: the held email, sent once OneUptime AI's work on its issues is
/// done, or waiting a minute more for it.
///
/// # Errors
///
/// When the email could not go to all it is for and another try may.
pub async fn send(
    deps: &ExecutorDeps,
    notice: &HeldOwnerNotice,
    ctx: &WorkerJobContext,
    now: DateTime<Utc>,
) -> Result<NoticeOutcome, String> {
    let pool = &deps.pool;
    let failed = |error: sqlx::Error| error.to_string();
    let store = (notice.project_id, notice.data_store_id);
    let issues = read_open(pool, store, &notice.issue_ids, None)
        .await
        .map_err(failed)?;
    if issues.is_empty() {
        return Ok(NoticeOutcome::Nothing);
    }
    let is_ai_working = is_automatic_ai_on(pool, notice.project_id)
        .await
        .map_err(failed)?;
    let waited_for = now.signed_duration_since(notice.opened_at);
    let max_wait =
        chrono::Duration::from_std(OWNER_NOTICE_MAX_WAIT).unwrap_or(chrono::Duration::MAX);
    if is_ai_working
        && waited_for < max_wait
        && is_any_still_worked_on(pool, notice, &issues)
            .await
            .map_err(failed)?
    {
        return Ok(NoticeOutcome::Waiting);
    }
    let mut lines = is_ai_working
        .then(|| OwnerAnalysisLines::new(deps, notice.project_id, notice.data_store_id));
    let lines = lines
        .as_mut()
        .map(|lines| lines as &mut dyn OwnerNoticeAnalysisLines);
    let emailed = notify_owners(deps, notice, &issues, lines, ctx).await?;
    Ok(NoticeOutcome::Sent { emailed })
}

/// `isAnyStillWorkedOn`: whether OneUptime AI's work on any of the issues is still to come - the
/// engine records each evaluation of an issue, whatever came of it, so an issue with no record
/// since the issues opened is still waited for.
async fn is_any_still_worked_on(
    pool: &PgPool,
    notice: &HeldOwnerNotice,
    issues: &[OpenedOnStore],
) -> Result<bool, sqlx::Error> {
    let ids: Vec<Uuid> = issues.iter().map(|issue| issue.issue_id).collect();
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
