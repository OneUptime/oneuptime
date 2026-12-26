//! What writing an on-call run tells the feed of the incident, alert or episode it pages
//! about - Node's `OnCallDutyPolicyExecutionLogService` & `OnCallRunStartedFeedEntry`:
//!
//! - a policy's run, as it is created, says that it started paging - or that it waits to, why
//!   and until when (`onCreateSuccess`, `writeInitialFeedEntryOrRemember`);
//! - a run that waited says so once it starts paging, and why when it started early
//!   (`startWaitingRun`);
//! - a page again says why the policy is paging again (`getRunPagedAgainMarkdown`);
//! - a run that goes on after it had ended says why (`#17698`);
//! - every run says how it ended - stopped and why, paged nobody, failed - and a direct page
//!   names who started it where a policy's run names the policy (`onUpdateSuccess`,
//!   `addRunStatusToFeed`);
//! - a failed initial start/waiting write is remembered in `OnCallRunStartedFeedPending` and
//!   idempotently retried on the worker's ticks and before ending the run
//!   (`recoverPendingInitialFeedEntry`, `recoverStartedFeedEntryForEscalation`,
//!   `recoverWaitingFeedEntry`, `#13627`).
//!
//! A direct page says nothing as it starts: each person it pages is an entry that names who
//! started it ([`super::effects`]). Neither does a test page, which pages about no record. The
//! record's feed only: Slack and Microsoft Teams hear of a run through its one message. None of
//! these fails the write it follows: what goes wrong is logged.

use super::effects::{person, refresh_run_message, PagingFeedDeps};
use super::run_text::{
    direct_page_status_markdown, is_run_status_feed_news, page_not_held_for_ai_markdown,
    run_goes_on_markdown, run_held_for_on_call_hours_markdown, run_paged_again_markdown,
    run_started_markdown, run_status_markdown, run_waiting_markdown, DirectPageStatusFeedTextInput,
    RunGoesOnFeedTextInput, RunPagedAgainFeedTextInput, RunStartedFeedTextInput,
    RunStatusFeedTextInput, RunWaitingFeedTextInput, RUN_COMPLETED, RUN_COMPLETED_NO_ONE_NOTIFIED,
    RUN_ERROR, RUN_EXECUTING, RUN_SCHEDULED, RUN_STARTED, RUN_WAITING,
};
use super::text::DirectPagePager;
use crate::escalation::TriggeredRecordKind;
use crate::hooks::ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE;
use crate::policy_runs::in_flight::{
    forget_started_feed, read_started_feed_pending, remember_started_feed, StartedFeedKind,
    StartedFeedPending, ON_CALL_RUN_STARTED_FEED_MAX_TRIES,
};
use crate::record_locks::{LockName, LockTimes, RecordLock};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_episode_feed::AlertEpisodeFeedEventType;
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::feed::{BLUE_500, GRAY_500, GREEN_500, RED_500, YELLOW_500};
use ou_model_hooks::incident_episode_feed::IncidentEpisodeFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::js;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use sqlx::{PgPool, Row};
use std::future::Future;
use std::time::Duration;
use uuid::Uuid;

/// The lock a run's initial entry is looked for and written under. Whoever creates a run or lets
/// a held one go tells of it, and so does the job that starts it, maybe at the same moment.
const INITIAL_ENTRY_LOCK: &str = "OnCallPolicyRun.initialFeedEntry";
const INITIAL_ENTRY_LOCK_TIMES: LockTimes = LockTimes {
    lasts: Duration::from_secs(5),
    wait: Duration::from_secs(5),
};

/// What became of a run, for its record's feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunFeedNews {
    /// The run was written for the first time (`onCreateSuccess`): a policy's run started
    /// paging, or waits to.
    Created,
    /// A run that waited started paging (`startWaitingRun` / AI hold release / early start).
    StartedFromWaiting,
    /// A scheduled run started paging. Told only of a run that waited and was started before
    /// its moment (its `pagingStartedEarlyReason` says why): a run scheduled from the start
    /// said so as it was created.
    ScheduledRunStarted,
    /// A page-again run started because its acknowledged record was not resolved in time
    /// (`getRunPagedAgainMarkdown`).
    PagedAgain {
        /// Which page again, starting at 1.
        page_again_number: i64,
        /// The policy's acknowledgement timeout in minutes.
        minutes: i64,
        /// Who acknowledged the record last, if known.
        acknowledged_by_user_id: Option<Uuid>,
    },
    /// It reached nobody because a schedule of its policy is in its off hours, and waits for
    /// its on-call hours to begin (`holdRunForOnCallHours`).
    HeldForOnCallHours {
        /// The schedule whose hours begin first.
        schedule_name: String,
    },
    /// Its status was written (`onUpdateSuccess`): how it ended, when that is news.
    StatusWritten,
    /// A run that had ended goes on: the state that had ended it was deleted from its record's
    /// state timeline (`#17698`).
    GoesOn {
        /// That state had resolved the record; else it had acknowledged it.
        was_resolved: bool,
    },
}

/// What a run's entries are written from (`addRunStatusToFeed`'s select).
#[derive(Debug, Clone)]
struct RunForFeed {
    id: Uuid,
    project_id: Uuid,
    /// The policy, when it names one that is not deleted: its id and name.
    policy: Option<(Uuid, String)>,
    /// It names a policy (`!isOnCallDirectPage`), whether or not the policy is still there.
    names_policy: bool,
    status: Option<String>,
    status_message: Option<String>,
    created_at: Option<DateTime<Utc>>,
    paging_starts_at: Option<DateTime<Utc>>,
    created_by_user_id: Option<Uuid>,
    triggered_by_user_id: Option<Uuid>,
    workflow_name: Option<String>,
    is_observer_page: bool,
    page_again_number: i64,
    event_type: Option<String>,
    started_early_reason: Option<String>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    alert_episode_id: Option<Uuid>,
    incident_episode_id: Option<Uuid>,
}

impl RunForFeed {
    /// It pages about a record (`isTriggeredByRecord`).
    fn is_triggered_by_record(&self) -> bool {
        self.incident_id.is_some()
            || self.alert_id.is_some()
            || self.alert_episode_id.is_some()
            || self.incident_episode_id.is_some()
    }

    /// Whether its start - or its wait - is an entry of its record's feed
    /// (`OnCallRunStartedFeedEntry.isApplicable`): a policy's run, not a direct page, a test
    /// page or a page again.
    fn has_start_entry(&self) -> bool {
        self.names_policy
            && self.event_type.as_deref() != Some("Test Page")
            && self.page_again_number <= 0
            && self.is_triggered_by_record()
    }

    /// The records it pages about, each with what its entries are called in that one's feed.
    fn records(&self) -> impl Iterator<Item = (WorkspaceRecord, &'static str)> + '_ {
        [
            (
                self.incident_id,
                WorkspaceEventType::Incident,
                IncidentFeedEventType::ON_CALL_POLICY.as_str(),
            ),
            (
                self.alert_id,
                WorkspaceEventType::Alert,
                AlertFeedEventType::ON_CALL_POLICY.as_str(),
            ),
            (
                self.alert_episode_id,
                WorkspaceEventType::AlertEpisode,
                AlertEpisodeFeedEventType::ON_CALL_POLICY.as_str(),
            ),
            (
                self.incident_episode_id,
                WorkspaceEventType::IncidentEpisode,
                IncidentEpisodeFeedEventType::ON_CALL_POLICY.as_str(),
            ),
        ]
        .into_iter()
        .filter_map(|(record_id, kind, feed_event)| {
            let record_id = record_id?.to_string();
            let record = WorkspaceRecord::new(self.project_id.to_string(), kind, record_id);
            Some((record, feed_event))
        })
    }

    /// Who started it by hand (`createdByUserId || triggeredByUserId`).
    fn started_by_user_id(&self) -> Option<Uuid> {
        self.created_by_user_id.or(self.triggered_by_user_id)
    }

    fn status(&self) -> &str {
        self.status.as_deref().unwrap_or_default()
    }

    /// The record noun for page-again feed copy (`"incident"`, `"alert"`, `"alert episode"`,
    /// `"incident episode"`).
    fn record_noun(&self) -> &'static str {
        if self.incident_id.is_some() {
            "incident"
        } else if self.alert_id.is_some() {
            "alert"
        } else if self.alert_episode_id.is_some() {
            "alert episode"
        } else if self.incident_episode_id.is_some() {
            "incident episode"
        } else {
            "record"
        }
    }
}

/// The run `run_id`, with its policy's name; none when it cannot be read.
async fn find_run_for_feed(pool: &PgPool, run_id: Uuid) -> Option<RunForFeed> {
    read_run_for_feed(pool, run_id)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("Could not read on-call run {run_id} to tell its feed: {error}");
            None
        })
}

/// [`find_run_for_feed`] for a caller that tries again when the run cannot be read.
async fn read_run_for_feed(pool: &PgPool, run_id: Uuid) -> Result<Option<RunForFeed>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT e."projectId", e."status", e."statusMessage", e."createdAt", e."pagingStartsAt",
               e."createdByUserId", e."triggeredByUserId", e."triggeredByWorkflowName",
               COALESCE(e."isObserverPage", false) AS "isObserverPage",
               COALESCE(e."pageAgainNumber", 0)::bigint AS "pageAgainNumber",
               e."userNotificationEventType", e."pagingStartedEarlyReason",
               e."triggeredByIncidentId", e."triggeredByAlertId",
               e."triggeredByAlertEpisodeId", e."triggeredByIncidentEpisodeId",
               (e."onCallDutyPolicyId" IS NOT NULL) AS "namesPolicy",
               p."_id" AS "policyId", p."name" AS "policyName"
           FROM "OnCallDutyPolicyExecutionLog" e
           LEFT JOIN "OnCallDutyPolicy" p
               ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let uuid = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    let Some(project_id) = uuid("projectId") else {
        return Ok(None);
    };
    Ok(Some(RunForFeed {
        id: run_id,
        project_id,
        policy: uuid("policyId").map(|id| (id, text("policyName").unwrap_or_default())),
        names_policy: row.try_get("namesPolicy").unwrap_or(false),
        status: text("status"),
        status_message: text("statusMessage"),
        created_at: row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten(),
        paging_starts_at: row
            .try_get::<Option<DateTime<Utc>>, _>("pagingStartsAt")
            .ok()
            .flatten(),
        created_by_user_id: uuid("createdByUserId"),
        triggered_by_user_id: uuid("triggeredByUserId"),
        workflow_name: text("triggeredByWorkflowName"),
        is_observer_page: row.try_get("isObserverPage").unwrap_or(false),
        page_again_number: row.try_get("pageAgainNumber").unwrap_or(0),
        event_type: text("userNotificationEventType"),
        started_early_reason: text("pagingStartedEarlyReason"),
        incident_id: uuid("triggeredByIncidentId"),
        alert_id: uuid("triggeredByAlertId"),
        alert_episode_id: uuid("triggeredByAlertEpisodeId"),
        incident_episode_id: uuid("triggeredByIncidentEpisodeId"),
    }))
}

/// The run's policy as a link to it in the Dashboard (`getPolicyLink`); none when the run names
/// none, or its policy is deleted.
fn policy_link(deps: PagingFeedDeps<'_>, run: &RunForFeed) -> Option<MarkdownText> {
    let (policy_id, name) = run.policy.as_ref()?;
    let link = deps.dashboard_url.add_route(&format!(
        "/{}/on-call-duty/policies/{policy_id}",
        run.project_id
    ));
    Some(FeedMarkdown::link(MarkdownArg::Text(name), &link))
}

/// How an entry of a run of `status` is drawn (`getDisplayColorByStatus`): a run that ended
/// having paged nobody is amber, not green - finishing without paging anyone is a failure of
/// what the policy exists to do.
pub fn run_status_color(status: &str) -> &'static str {
    match status {
        RUN_STARTED | RUN_EXECUTING | RUN_COMPLETED_NO_ONE_NOTIFIED => YELLOW_500,
        RUN_COMPLETED => GREEN_500,
        RUN_ERROR => RED_500,
        RUN_WAITING | RUN_SCHEDULED => BLUE_500,
        _ => BLUE_500,
    }
}

/// One entry of the run's record's feed (`addToRecordFeed`), returning any write error so
/// callers that track pending retries (`OnCallRunStartedFeedPending`) know when a write failed.
/// Feed-only: Slack, Microsoft Teams, Mattermost and Matrix hear of the run through its single
/// live message (`OnCallPolicyRunMessage.refresh`).
fn write_run_entry_checked<'a>(
    deps: PagingFeedDeps<'a>,
    run: &'a RunForFeed,
    markdown: &'a str,
    color: &'a str,
    user_id: Option<Uuid>,
    posted_at: Option<DateTime<Utc>>,
) -> BoxFuture<'a, Result<(), DbError>> {
    // On the heap: an entry is written within the hooks of the record it is about, which are deep
    // enough for a worker's stack without it.
    Box::pin(async move {
        let feeds = RecordFeeds::default();
        let user = user_id.map(|id| id.to_string());
        for (record, feed_event) in run.records() {
            let mut entry = RecordEntry::new(feed_event, markdown).color(color);
            if let Some(user) = user.as_deref() {
                entry = entry.by_user(user);
            }
            if let Some(at) = posted_at {
                entry = entry.at(at);
            }
            feeds.write_checked(deps.service, &record, entry).await?;
        }
        Ok(())
    })
}

/// One entry of the run's record's feed (`addToRecordFeed`), logging and swallowing errors so
/// non-initial feed writes never stop paging.
async fn write_run_entry(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    markdown: &str,
    color: &str,
    user_id: Option<Uuid>,
    posted_at: Option<DateTime<Utc>>,
) {
    if let Err(err) = write_run_entry_checked(deps, run, markdown, color, user_id, posted_at).await
    {
        tracing::error!(
            run_id = %run.id,
            project_id = %run.project_id,
            error = %err,
            "Could not write on-call run entry to record feed; paging continues"
        );
    }
}

// ============================================================================
// Initial Feed Entry Idempotency & Durability (`OnCallRunStartedFeedEntry`)
// ============================================================================

const STARTED_BY_MARKER: &str = "started on-call policy ";
const WAITING_AFTER_STARTED_BY: [&str; 2] = [
    ". It is not paging yet.",
    " as observers. It is not paging yet.",
];
const WAITING_AFTER_POLICY: [&str; 2] = [" is not paging yet.", " is not paging as observers yet."];
const STARTED_AFTER_STARTED_BY: [&str; 2] = [".", " as observers."];
const STARTED_AFTER_POLICY: [&str; 4] = [
    " started paging.",
    " started paging as observers.",
    " started paging early.",
    " started paging as observers early.",
];

/// Whether `markdown` is a `"started"` or `"waiting"` feed entry for `policy_id`
/// (`OnCallRunStartedFeedEntry.matchesMarkdown`). Survives policy renames by matching
/// `/on-call-duty/policies/<policyId>` and never false-positives on policy names containing
/// phrases like `"started paging"`.
pub fn matches_initial_feed_markdown(
    markdown: &str,
    policy_id: Uuid,
    policy_link: Option<&str>,
    kind: StartedFeedKind,
) -> bool {
    let trimmed = markdown.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some((start, end)) = find_policy_bold_span(trimmed, &policy_id.to_string(), policy_link)
    else {
        return false;
    };
    let before = &trimmed[..start];
    let after = &trimmed[end..];
    let is_started_by = before.ends_with(STARTED_BY_MARKER);
    match kind {
        StartedFeedKind::Waiting => {
            if is_started_by
                && WAITING_AFTER_STARTED_BY
                    .iter()
                    .any(|p| after.starts_with(p))
            {
                return true;
            }
            WAITING_AFTER_POLICY.iter().any(|p| after.starts_with(p))
        }
        StartedFeedKind::Started => {
            if is_started_by && STARTED_AFTER_STARTED_BY.contains(&after) {
                return true;
            }
            STARTED_AFTER_POLICY.iter().any(|p| after.starts_with(p))
        }
    }
}

fn find_policy_bold_span(
    markdown: &str,
    policy_id: &str,
    policy_link: Option<&str>,
) -> Option<(usize, usize)> {
    // 1. Exact bold policyLink match (also supports custom/stubbed URLs).
    if let Some(link) = policy_link.filter(|l| !l.is_empty()) {
        let mut search_from = 0usize;
        while search_from < markdown.len() {
            let Some(rel) = markdown[search_from..].find(link) else {
                break;
            };
            let exact_index = search_from + rel;
            let link_end = exact_index + link.len();
            if exact_index >= 2
                && markdown.get(exact_index - 2..exact_index) == Some("**")
                && markdown.get(link_end..link_end + 2) == Some("**")
            {
                return Some((exact_index - 2, link_end + 2));
            }
            search_from = link_end;
        }
    }

    // 2. Match by policy URL path `/on-call-duty/policies/<policyId>` (survives policy renames).
    let policy_path = format!("/on-call-duty/policies/{}", policy_id.to_ascii_lowercase());
    let lower = markdown.to_ascii_lowercase();
    let mut search_from = 0usize;
    while search_from < lower.len() {
        let rel = lower[search_from..].find(&policy_path)?;
        let path_index = search_from + rel;
        let after_path = path_index + policy_path.len();
        let next_char = lower[after_path..].chars().next();
        if !matches!(next_char, Some(')' | '/' | '?' | '#')) {
            search_from = after_path;
            continue;
        }
        let Some(close_rel) = markdown[after_path..].find(")**") else {
            search_from = after_path;
            continue;
        };
        let close_index = after_path + close_rel;
        let between = &markdown[after_path..close_index];
        if between.contains(')') || between.contains(' ') || between.contains('\n') {
            search_from = after_path;
            continue;
        }
        let Some(url_open) = markdown[..path_index].rfind("](") else {
            search_from = after_path;
            continue;
        };
        let url_prefix = &markdown[url_open + 2..path_index];
        if url_prefix.contains(')') || url_prefix.contains(' ') || url_prefix.contains('\n') {
            search_from = after_path;
            continue;
        }
        let Some(bold_open) = markdown[..url_open].rfind("**[") else {
            search_from = after_path;
            continue;
        };
        return Some((bold_open, close_index + 3));
    }
    None
}

/// Truncates `at` to whole milliseconds, matching `IncidentFeedItem` / `AlertFeedItem`
/// serialization (`SecondsFormat::Millis`) and JavaScript `Date` precision so `postedAt >= since`
/// in [`initial_entries_posted`] always matches an entry written for the same timestamp.
fn floor_to_millis(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// The earliest timestamp (`postedAt`) at which this run's initial `"started"` or `"waiting"`
/// feed entry applies (`OnCallRunStartedFeedEntry.getSince`).
fn initial_feed_since(
    run: &RunForFeed,
    kind: StartedFeedKind,
    explicit: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let raw = if let Some(at) = explicit {
        Some(at)
    } else if kind == StartedFeedKind::Waiting {
        run.created_at
    } else if run.status() != RUN_WAITING {
        run.paging_starts_at.or(run.created_at)
    } else {
        run.created_at
    };
    raw.map(floor_to_millis)
}

/// When the `"started"` or `"waiting"` entries for `run`'s policy were posted that the record's
/// feed holds at or after `since` (`OnCallRunStartedFeedEntry.hasFeedItem`).
async fn initial_entries_posted(
    pool: &PgPool,
    run: &RunForFeed,
    kind: StartedFeedKind,
    policy_link: &str,
    since: Option<DateTime<Utc>>,
) -> Result<Vec<Option<DateTime<Utc>>>, DbError> {
    let Some((policy_id, _)) = run.policy else {
        return Ok(Vec::new());
    };
    let (table, fk_col, event_col, record_id) = if let Some(id) = run.incident_id {
        ("IncidentFeed", "incidentId", "incidentFeedEventType", id)
    } else if let Some(id) = run.alert_id {
        ("AlertFeed", "alertId", "alertFeedEventType", id)
    } else if let Some(id) = run.alert_episode_id {
        (
            "AlertEpisodeFeed",
            "alertEpisodeId",
            "alertEpisodeFeedEventType",
            id,
        )
    } else if let Some(id) = run.incident_episode_id {
        (
            "IncidentEpisodeFeed",
            "incidentEpisodeId",
            "incidentEpisodeFeedEventType",
            id,
        )
    } else {
        return Ok(Vec::new());
    };

    let sql = format!(
        r#"SELECT "feedInfoInMarkdown", "postedAt"
           FROM "{table}"
           WHERE "{fk_col}" = $1
             AND "projectId" = $2
             AND "{event_col}" = 'OnCallPolicy'
             AND "deletedAt" IS NULL
             AND ($3::timestamptz IS NULL OR "postedAt" >= $3)
           LIMIT 10000"#
    );
    let rows: Vec<(Option<String>, Option<DateTime<Utc>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(record_id)
            .bind(run.project_id)
            .bind(since)
            .fetch_all(pool)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;

    Ok(rows
        .into_iter()
        .filter(|(md_opt, posted_at)| {
            if let (Some(since_at), Some(at)) = (since, *posted_at) {
                if at < since_at {
                    return false;
                }
            }
            md_opt.as_deref().is_some_and(|md| {
                matches_initial_feed_markdown(md, policy_id, Some(policy_link), kind)
            })
        })
        .map(|(_, posted_at)| posted_at)
        .collect())
}

/// Does `work` on the initial entry of `run` while nobody else looks for it or writes it.
fn alone_with_initial_entry<'a, T: Send + 'a>(
    run: &'a RunForFeed,
    work: impl Future<Output = T> + Send + 'a,
) -> BoxFuture<'a, T> {
    Box::pin(async move {
        let name = LockName::new(INITIAL_ENTRY_LOCK, run.id.to_string());
        let held = RecordLock::take(name, INITIAL_ENTRY_LOCK_TIMES).await;
        let done = work.await;
        held.release().await;
        done
    })
}

fn build_initial_feed_entry(
    run: &RunForFeed,
    kind: StartedFeedKind,
    link: MarkdownText,
    started_early_reason: Option<&str>,
    started_from_waiting: Option<bool>,
) -> (String, &'static str, Option<Uuid>) {
    if kind == StartedFeedKind::Waiting {
        let started_by = run.started_by_user_id();
        let markdown = run_waiting_markdown(&RunWaitingFeedTextInput {
            policy_link: link,
            is_started_by_someone: started_by.is_some(),
            started_by_workflow_name: run.workflow_name.clone(),
            waiting_message: run.status_message.clone(),
            is_observer_page: run.is_observer_page,
        });
        return (markdown, BLUE_500, started_by);
    }

    let from_waiting = started_from_waiting.unwrap_or_else(|| {
        run.paging_starts_at.is_some()
            || started_early_reason
                .map(js::trim)
                .is_some_and(|s| !s.is_empty())
            || run
                .started_early_reason
                .as_deref()
                .map(js::trim)
                .is_some_and(|s| !s.is_empty())
    });

    if from_waiting {
        let reason = started_early_reason
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                run.started_early_reason
                    .as_deref()
                    .map(js::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_string);
        let markdown = run_started_markdown(&RunStartedFeedTextInput {
            policy_link: link,
            is_started_by_someone: false,
            started_by_workflow_name: None,
            started_early_reason: reason,
            is_observer_page: run.is_observer_page,
        });
        return (markdown, YELLOW_500, None);
    }

    let started_by = run.started_by_user_id();
    let markdown = run_started_markdown(&RunStartedFeedTextInput {
        policy_link: link,
        is_started_by_someone: started_by.is_some(),
        started_by_workflow_name: run.workflow_name.clone(),
        started_early_reason: None,
        is_observer_page: run.is_observer_page,
    });
    (markdown, YELLOW_500, started_by)
}

fn is_permanent_feed_error(err: &DbError) -> bool {
    matches!(
        err,
        DbError::BadData(_)
            | DbError::NotFound(_)
            | DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotAuthenticated(_)
    )
}

/// Idempotently ensures a run's `"started"` or `"waiting"` entry is present in its record's
/// feed (`OnCallDutyPolicyExecutionLogService.ensureInitialFeedEntryWritten`, `#13627`).
async fn ensure_initial_feed_entry_written(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    kind: StartedFeedKind,
    since: Option<DateTime<Utc>>,
    started_early_reason: Option<&str>,
    started_from_waiting: Option<bool>,
) -> Result<(), DbError> {
    if !run.has_start_entry()
        || (run.status() == RUN_ERROR
            && run.status_message.as_deref() == Some(ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE))
    {
        return Ok(());
    }
    let Some(link) = policy_link(deps, run) else {
        return Ok(());
    };
    let since = initial_feed_since(run, kind, since);
    alone_with_initial_entry(run, async {
        let posted = initial_entries_posted(deps.pool, run, kind, link.as_str(), since).await?;
        if !posted.is_empty() {
            return Ok(());
        }
        let (markdown, color, user_id) =
            build_initial_feed_entry(run, kind, link, started_early_reason, started_from_waiting);
        write_run_entry_checked(deps, run, &markdown, color, user_id, since).await
    })
    .await
}

/// A policy's run, as it was created (`onCreateSuccess`, `writeInitialFeedEntryOrRemember`):
/// that it started paging, or that it waits to and why, posted at the moment it was created.
/// On write failure, remembers the run in `OnCallRunStartedFeedPending` for retry (`#13627`).
async fn tell_created(deps: PagingFeedDeps<'_>, run: &RunForFeed) {
    if !run.has_start_entry()
        || (run.status() == RUN_ERROR
            && run.status_message.as_deref() == Some(ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE))
    {
        return;
    }
    let Some(link) = policy_link(deps, run) else {
        return;
    };
    let kind = if run.status() == RUN_WAITING {
        StartedFeedKind::Waiting
    } else {
        StartedFeedKind::Started
    };
    let since = initial_feed_since(run, kind, None);
    let written = alone_with_initial_entry(run, async {
        // The job may have started the run by now, and told of it: at this moment of the feed.
        let posted = initial_entries_posted(deps.pool, run, kind, link.as_str(), since).await?;
        if posted.contains(&since) {
            return Ok(());
        }
        let (markdown, color, user_id) =
            build_initial_feed_entry(run, kind, link, None, Some(false));
        write_run_entry_checked(deps, run, &markdown, color, user_id, since).await
    })
    .await;
    if let Err(err) = written {
        tracing::error!(
            run_id = %run.id,
            project_id = %run.project_id,
            error = %err,
            "Could not say in the feed that on-call run {} {}; paging anyway and trying again later.",
            run.id,
            if kind == StartedFeedKind::Waiting {
                "is waiting to page"
            } else {
                "started paging"
            }
        );
        if let Some(cache) = deps.cache {
            remember_started_feed(
                cache,
                &run.id.to_string(),
                &StartedFeedPending {
                    kind,
                    failed_tries: 1,
                    since,
                    started_early_reason: None,
                },
            )
            .await;
        }
    }
}

/// A run that waited, starting to page (`startWaitingRun`): by OneUptime, credited to nobody,
/// with why it started before its moment when it did. Idempotent so releasing early + the
/// worker's `ScheduledRunStarted` write the entry exactly once, and remembers failures for
/// worker retry (`#13627`).
async fn tell_started_from_waiting(deps: PagingFeedDeps<'_>, run: &RunForFeed) {
    if !run.has_start_entry() {
        return;
    }
    let since = initial_feed_since(run, StartedFeedKind::Started, None);
    let reason = run
        .started_early_reason
        .as_deref()
        .map(js::trim)
        .filter(|s| !s.is_empty());
    match ensure_initial_feed_entry_written(
        deps,
        run,
        StartedFeedKind::Started,
        since,
        reason,
        Some(true),
    )
    .await
    {
        Ok(()) => {
            if let Some(cache) = deps.cache {
                forget_started_feed(cache, &run.id.to_string()).await;
            }
        }
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                project_id = %run.project_id,
                error = %err,
                "Could not say in the feed that waiting on-call run {} started paging; paging anyway and trying again later.",
                run.id
            );
            if let Some(cache) = deps.cache {
                remember_started_feed(
                    cache,
                    &run.id.to_string(),
                    &StartedFeedPending {
                        kind: StartedFeedKind::Started,
                        failed_tries: 1,
                        since,
                        started_early_reason: reason.map(str::to_string),
                    },
                )
                .await;
            }
        }
    }
}

/// A page again starting because an acknowledged record stayed unresolved past the policy's
/// acknowledgement timeout (`OnCallFeedText.getRunPagedAgainMarkdown`).
async fn tell_paged_again(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    page_again_number: i64,
    minutes: i64,
    acknowledged_by_user_id: Option<Uuid>,
) {
    let Some(link) = policy_link(deps, run) else {
        return;
    };
    let acknowledged_by = match acknowledged_by_user_id {
        Some(user_id) => person(deps, user_id, run.project_id).await,
        None => None,
    };
    let markdown = run_paged_again_markdown(&RunPagedAgainFeedTextInput {
        policy_link: link,
        page_again_number,
        minutes,
        record_kind: run.record_noun().to_string(),
        acknowledged_by,
    });
    write_run_entry(deps, run, &markdown, YELLOW_500, None, None).await;
}

/// Until when a run waits that found nobody on call in `schedule`.
async fn tell_held_for_on_call_hours(deps: PagingFeedDeps<'_>, run: &RunForFeed, schedule: &str) {
    // One that ended since says how.
    let message = run.status_message.as_deref();
    let Some(message) = message.filter(|_| run.status() == RUN_WAITING) else {
        return;
    };
    if let Some(link) = policy_link(deps, run) {
        let markdown = run_held_for_on_call_hours_markdown(&link, schedule, message);
        write_run_entry(deps, run, &markdown, BLUE_500, None, None).await;
    }
}

/// A run that had ended goes on, and why: a policy's run names the policy, a direct page whoever
/// started it.
async fn tell_goes_on(deps: PagingFeedDeps<'_>, run: &RunForFeed, was_resolved: bool) {
    let (policy_link, pager) = if run.names_policy {
        let Some(link) = policy_link(deps, run) else {
            return;
        };
        (Some(link), DirectPagePager::default())
    } else {
        (None, direct_pager_of(deps, run).await)
    };
    let markdown = run_goes_on_markdown(&RunGoesOnFeedTextInput {
        policy_link,
        pager,
        is_waiting: run.status() == RUN_WAITING,
        record_kind: run.record_noun().to_string(),
        was_resolved,
    });
    write_run_entry(
        deps,
        run,
        &markdown,
        run_status_color(run.status()),
        None,
        None,
    )
    .await;
}

/// Who started a direct page (`getDirectPagePager`): the workflow, by the name the run recorded,
/// or the person, as a link to them.
async fn direct_pager_of(deps: PagingFeedDeps<'_>, run: &RunForFeed) -> DirectPagePager {
    let workflow_name = run
        .workflow_name
        .clone()
        .filter(|name| !js::trim(name).is_empty());
    let started_by_user = match (&workflow_name, run.triggered_by_user_id) {
        (None, Some(user_id)) => person(deps, user_id, run.project_id).await,
        _ => None,
    };
    DirectPagePager {
        workflow_name,
        started_by_user,
    }
}

/// The run's status as an entry of its record's feed (`addRunStatusToFeed`): recovers any
/// pending initial `"started"` / `"waiting"` feed entry first so it appears before the ending,
/// then writes how the run ended (and why when that adds something). Where it `may_be_told`
/// already, the feed is asked first. Whether that is news: not what the feed says already, nor
/// what may be told and has no words there.
async fn tell_status(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    may_be_told: bool,
) -> Result<bool, DbError> {
    let status = run.status();
    if !is_run_status_feed_news(Some(status)) {
        return Ok(!may_be_told);
    }
    if let Some(cache) = deps.cache {
        if let Some(pending) = read_started_feed_pending(cache, &run.id.to_string()).await {
            recover_pending_initial_feed_entry_for_run(deps, run, &pending).await;
        }
    }
    let markdown = if run.names_policy {
        let Some(link) = policy_link(deps, run) else {
            return Ok(!may_be_told);
        };
        run_status_markdown(&RunStatusFeedTextInput {
            status: status.to_string(),
            policy_link: link,
            status_message: run.status_message.clone(),
        })
    } else {
        direct_page_status_markdown(&DirectPageStatusFeedTextInput {
            status: status.to_string(),
            pager: direct_pager_of(deps, run).await,
            status_message: run.status_message.clone(),
        })
    };
    if may_be_told && is_said_since_its_start(deps, run, &markdown).await? {
        return Ok(false);
    }
    write_run_entry_checked(deps, run, &markdown, run_status_color(status), None, None).await?;
    Ok(true)
}

/// Whether the feed of a run's record holds an entry with the words `markdown` since the run was
/// created.
async fn is_said_since_its_start(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    markdown: &str,
) -> Result<bool, DbError> {
    let (Some((record, feed_event)), Some(since)) = (run.records().next(), run.created_at) else {
        return Ok(false);
    };
    let is_the_one = |said: &str| said == markdown;
    RecordFeeds::default()
        .has_entry_since(deps.service, &record, feed_event, since, is_the_one)
        .await
}

/// Tells the feed of the record the run `run_id` pages about how the run ended, as [`tell_run`]
/// does, for a caller that tries again when it cannot be told. Where it `may_be_told` already, the
/// feed is asked first. Whether that is news to anyone.
pub(crate) async fn tell_run_ended(
    deps: PagingFeedDeps<'_>,
    run_id: Uuid,
    may_be_told: bool,
) -> Result<bool, DbError> {
    let run = read_run_for_feed(deps.pool, run_id).await;
    let run = run.map_err(|error| DbError::Database(error.to_string()))?;
    let Some(run) = run.filter(RunForFeed::is_triggered_by_record) else {
        return Ok(!may_be_told);
    };
    let is_news = tell_status(deps, &run, may_be_told).await;
    refresh_run_message(deps, Some(run.id));
    is_news
}

/// Retries a pending `"started"` or `"waiting"` feed entry from `OnCallRunStartedFeedPending`
/// (`OnCallDutyPolicyExecutionLogService.recoverPendingInitialFeedEntry`, `#13627`). Never
/// throws so paging and status updates always proceed.
pub async fn recover_pending_initial_feed_entry(
    deps: PagingFeedDeps<'_>,
    run_id: Uuid,
    pending: &StartedFeedPending,
) {
    let Some(run) = find_run_for_feed(deps.pool, run_id).await else {
        if let Some(cache) = deps.cache {
            forget_started_feed(cache, &run_id.to_string()).await;
        }
        return;
    };
    recover_pending_initial_feed_entry_for_run(deps, &run, pending).await;
}

async fn recover_pending_initial_feed_entry_for_run(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    pending: &StartedFeedPending,
) {
    let run_id_str = run.id.to_string();
    // A waiting run that has already started paging no longer needs a stale "waiting" entry.
    if pending.kind == StartedFeedKind::Waiting
        && matches!(run.status(), RUN_STARTED | RUN_EXECUTING)
    {
        if let Some(cache) = deps.cache {
            forget_started_feed(cache, &run_id_str).await;
        }
        return;
    }

    match ensure_initial_feed_entry_written(
        deps,
        run,
        pending.kind,
        pending.since,
        pending.started_early_reason.as_deref(),
        None,
    )
    .await
    {
        Ok(()) => {
            if let Some(cache) = deps.cache {
                forget_started_feed(cache, &run_id_str).await;
            }
        }
        Err(err) => {
            let next_failed_tries = pending.failed_tries.saturating_add(1);
            if is_permanent_feed_error(&err)
                || next_failed_tries >= ON_CALL_RUN_STARTED_FEED_MAX_TRIES
            {
                tracing::error!(
                    run_id = %run.id,
                    project_id = %run.project_id,
                    error = %err,
                    "Could not write the initial feed entry of on-call execution log {} after {} tries; giving up so the run keeps paging.",
                    run.id,
                    next_failed_tries
                );
                if let Some(cache) = deps.cache {
                    forget_started_feed(cache, &run_id_str).await;
                }
                return;
            }
            tracing::warn!(
                run_id = %run.id,
                project_id = %run.project_id,
                error = %err,
                "Could not write the initial feed entry of on-call execution log {} (try {} of {}); trying again on its next tick.",
                run.id,
                next_failed_tries,
                ON_CALL_RUN_STARTED_FEED_MAX_TRIES
            );
            if let Some(cache) = deps.cache {
                remember_started_feed(
                    cache,
                    &run_id_str,
                    &StartedFeedPending {
                        kind: pending.kind,
                        failed_tries: next_failed_tries,
                        since: pending.since,
                        started_early_reason: pending.started_early_reason.clone(),
                    },
                )
                .await;
            }
        }
    }
}

/// Ensures a run handed over to its escalation before its first level ever started (after a
/// server stop or a start failure) has its `"started"` entry in its record's feed before
/// Level 1 pages (`recoverStartedFeedEntryForEscalation`, `#13627`).
pub async fn recover_started_feed_entry_for_escalation(deps: PagingFeedDeps<'_>, run_id: Uuid) {
    let Some(run) = find_run_for_feed(deps.pool, run_id).await else {
        return;
    };
    if !run.has_start_entry() {
        return;
    }
    match ensure_initial_feed_entry_written(deps, &run, StartedFeedKind::Started, None, None, None)
        .await
    {
        Ok(()) => {
            if let Some(cache) = deps.cache {
                forget_started_feed(cache, &run_id.to_string()).await;
            }
        }
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                project_id = %run.project_id,
                error = %err,
                "Could not ensure the started feed entry of on-call execution log {} before starting its first escalation rule; paging anyway and trying again later.",
                run.id
            );
            if let Some(cache) = deps.cache {
                remember_started_feed(
                    cache,
                    &run_id.to_string(),
                    &StartedFeedPending {
                        kind: StartedFeedKind::Started,
                        failed_tries: 1,
                        since: initial_feed_since(&run, StartedFeedKind::Started, None),
                        started_early_reason: run.started_early_reason.clone(),
                    },
                )
                .await;
            }
        }
    }
}

/// Ensures a `Waiting` run found already in the database during take-over has its
/// `"is not paging yet"` entry in its record's feed (`recoverWaitingFeedEntry`, `#13627`).
pub async fn recover_waiting_feed_entry(deps: PagingFeedDeps<'_>, run_id: Uuid) {
    let Some(run) = find_run_for_feed(deps.pool, run_id).await else {
        return;
    };
    if run.status() != RUN_WAITING {
        return;
    }
    match ensure_initial_feed_entry_written(
        deps,
        &run,
        StartedFeedKind::Waiting,
        None,
        None,
        Some(false),
    )
    .await
    {
        Ok(()) => {
            if let Some(cache) = deps.cache {
                forget_started_feed(cache, &run_id.to_string()).await;
            }
        }
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                project_id = %run.project_id,
                error = %err,
                "Could not ensure the waiting feed entry of on-call execution log {} during take-over; trying again later.",
                run.id
            );
            if let Some(cache) = deps.cache {
                remember_started_feed(
                    cache,
                    &run_id.to_string(),
                    &StartedFeedPending {
                        kind: StartedFeedKind::Waiting,
                        failed_tries: 1,
                        since: initial_feed_since(&run, StartedFeedKind::Waiting, None),
                        started_early_reason: None,
                    },
                )
                .await;
            }
        }
    }
}

/// Tells the feed of the record the run `run_id` pages about what became of it (`news`). A run
/// that pages about no record tells nothing.
pub async fn tell_run(deps: PagingFeedDeps<'_>, run_id: Uuid, news: RunFeedNews) {
    let Some(run) = find_run_for_feed(deps.pool, run_id).await else {
        return;
    };
    if !run.is_triggered_by_record() {
        return;
    }
    match news {
        RunFeedNews::Created => tell_created(deps, &run).await,
        RunFeedNews::StartedFromWaiting => tell_started_from_waiting(deps, &run).await,
        RunFeedNews::ScheduledRunStarted => {
            let started_early = run
                .started_early_reason
                .as_deref()
                .is_some_and(|reason| !js::trim(reason).is_empty());
            if started_early {
                tell_started_from_waiting(deps, &run).await;
            }
        }
        RunFeedNews::PagedAgain {
            page_again_number,
            minutes,
            acknowledged_by_user_id,
        } => {
            tell_paged_again(
                deps,
                &run,
                page_again_number,
                minutes,
                acknowledged_by_user_id,
            )
            .await
        }
        RunFeedNews::HeldForOnCallHours { schedule_name } => {
            tell_held_for_on_call_hours(deps, &run, &schedule_name).await;
        }
        RunFeedNews::StatusWritten => {
            if let Err(error) = tell_status(deps, &run, false).await {
                tracing::error!(
                    run_id = %run.id,
                    project_id = %run.project_id,
                    %error,
                    "Could not write how an on-call run ended to record feed; paging continues"
                );
            }
        }
        RunFeedNews::GoesOn { was_resolved } => tell_goes_on(deps, &run, was_resolved).await,
    }
    // Every run lifecycle transition keeps the single live workspace message up to date
    // (`OnCallDutyPolicyExecutionLogService.ts`: `OnCallPolicyRunMessage.refresh(run.id)`).
    refresh_run_message(deps, Some(run.id));
}

/// Says in the feed of a new incident or alert why its page was not held for OneUptime AI though
/// an on-call rule would have let it respond first: whoever set the rule reads there what it
/// would need.
pub(crate) async fn tell_why_ai_does_not_hold(
    service: &PgService,
    kind: TriggeredRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    reason: &str,
) {
    let (event_type, feed_event) = match kind {
        TriggeredRecordKind::Incident => (
            WorkspaceEventType::Incident,
            IncidentFeedEventType::ON_CALL_POLICY.as_str(),
        ),
        TriggeredRecordKind::Alert => (
            WorkspaceEventType::Alert,
            AlertFeedEventType::ON_CALL_POLICY.as_str(),
        ),
        _ => return,
    };
    let record = WorkspaceRecord::new(project_id.to_string(), event_type, record_id.to_string());
    let markdown = page_not_held_for_ai_markdown(reason);
    let entry = RecordEntry::new(feed_event, &markdown).color(GRAY_500);
    let feeds = RecordFeeds::default();
    if let Err(error) = feeds.write_checked(service, &record, entry).await {
        tracing::error!(%project_id, %record_id, %error, "Could not say in the feed why a page was not held for OneUptime AI");
    }
}

/// The runs `run_ids` were created (`onCreateSuccess`): each policy's run says it started
/// paging, or that it waits to.
pub async fn tell_runs_created(deps: PagingFeedDeps<'_>, run_ids: &[Uuid]) {
    for run_id in run_ids {
        tell_run(deps, *run_id, RunFeedNews::Created).await;
    }
}

/// What a write of a run's status from `before` to `after` tells (none: the run was created, or
/// its status did not change): a run that waited started paging, or how a run ended. A run that
/// is created tells its start through whoever created it, once it is whole.
pub fn news_of_status_change(before: Option<&str>, after: Option<&str>) -> Option<RunFeedNews> {
    let before = before?;
    if Some(before) == after {
        return None;
    }
    if before == RUN_WAITING && matches!(after, Some(RUN_STARTED | RUN_EXECUTING)) {
        return Some(RunFeedNews::StartedFromWaiting);
    }
    is_run_status_feed_news(after).then_some(RunFeedNews::StatusWritten)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_change_tells_a_start_from_waiting_or_an_ending() {
        assert_eq!(news_of_status_change(None, Some(RUN_SCHEDULED)), None);
        assert_eq!(
            news_of_status_change(Some(RUN_EXECUTING), Some(RUN_EXECUTING)),
            None
        );
        assert_eq!(
            news_of_status_change(Some(RUN_SCHEDULED), Some(RUN_STARTED)),
            None
        );
        assert_eq!(
            news_of_status_change(Some(RUN_STARTED), Some(RUN_EXECUTING)),
            None
        );
        assert_eq!(
            news_of_status_change(Some(RUN_WAITING), Some(RUN_EXECUTING)),
            Some(RunFeedNews::StartedFromWaiting)
        );
        assert_eq!(
            news_of_status_change(Some(RUN_EXECUTING), Some(RUN_COMPLETED)),
            Some(RunFeedNews::StatusWritten)
        );
        assert_eq!(
            news_of_status_change(Some(RUN_WAITING), Some(RUN_ERROR)),
            Some(RunFeedNews::StatusWritten)
        );
    }

    #[test]
    fn a_runs_entry_is_drawn_in_nodes_colours() {
        assert_eq!(run_status_color(RUN_WAITING), BLUE_500);
        assert_eq!(run_status_color(RUN_SCHEDULED), BLUE_500);
        assert_eq!(run_status_color(RUN_STARTED), YELLOW_500);
        assert_eq!(run_status_color(RUN_EXECUTING), YELLOW_500);
        assert_eq!(run_status_color(RUN_COMPLETED_NO_ONE_NOTIFIED), YELLOW_500);
        assert_eq!(run_status_color(RUN_COMPLETED), GREEN_500);
        assert_eq!(run_status_color(RUN_ERROR), RED_500);
    }

    #[test]
    fn initial_feed_markdown_matcher_handles_renames_and_distinguishes_started_from_waiting() {
        let policy_id = Uuid::new_v4();
        let old_link =
            format!("[Old Name](https://x/dashboard/p/on-call-duty/policies/{policy_id})");
        let new_link =
            format!("[New Name](https://x/dashboard/p/on-call-duty/policies/{policy_id})");

        let started = format!("On-call policy **{old_link}** started paging.");
        let started_early = format!(
            "On-call policy **{old_link}** started paging early. The alert now matches on-call rule \"P1\", which pages right away."
        );
        let waiting =
            format!("On-call policy **{old_link}** is not paging yet. Waiting for working hours.");
        let by_person = format!("started on-call policy **{old_link}**.");
        let by_person_waiting =
            format!("started on-call policy **{old_link}**. It is not paging yet.");
        let stopped = format!("On-call policy **{old_link}** stopped paging.");

        assert!(matches_initial_feed_markdown(
            &started,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Started
        ));
        assert!(matches_initial_feed_markdown(
            &started_early,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Started
        ));
        assert!(!matches_initial_feed_markdown(
            &waiting,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Started
        ));
        assert!(matches_initial_feed_markdown(
            &waiting,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Waiting
        ));
        assert!(matches_initial_feed_markdown(
            &by_person,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Started
        ));
        assert!(matches_initial_feed_markdown(
            &by_person_waiting,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Waiting
        ));
        assert!(!matches_initial_feed_markdown(
            &stopped,
            policy_id,
            Some(&new_link),
            StartedFeedKind::Started
        ));
        // A policy named "started paging" in a stopped message is NOT mistaken for started.
        let tricky = format!(
            "On-call policy **[started paging](https://x/dashboard/p/on-call-duty/policies/{policy_id})** stopped paging."
        );
        assert!(!matches_initial_feed_markdown(
            &tricky,
            policy_id,
            None,
            StartedFeedKind::Started
        ));
    }
}
