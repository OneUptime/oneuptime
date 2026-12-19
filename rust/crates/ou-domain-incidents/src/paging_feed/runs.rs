//! What writing an on-call run tells the feed of the incident, alert or episode it pages
//! about - Node's `OnCallDutyPolicyExecutionLogService`:
//!
//! - a policy's run, as it is created, says that it started paging - or that it waits to, why
//!   and until when (`onCreateSuccess`, `writeInitialFeedEntryOrRemember`);
//! - a run that waited says so once it starts paging, and why when it started early
//!   (`startWaitingRun`);
//! - every run says how it ended - stopped and why, paged nobody, failed - and a direct page
//!   names who started it where a policy's run names the policy (`onUpdateSuccess`,
//!   `addRunStatusToFeed`).
//!
//! A direct page says nothing as it starts: each person it pages is an entry that names who
//! started it ([`super::effects`]). Neither does a test page, which pages about no record, nor a
//! page again, whose start says why it pages again. The record's feed only: Slack and Microsoft
//! Teams hear of a run through its one message. None of these fails the write it follows: what
//! goes wrong is logged.

use super::effects::{person, PagingFeedDeps};
use super::run_text::{
    direct_page_status_markdown, is_run_status_feed_news, run_started_markdown,
    run_status_markdown, run_waiting_markdown, DirectPageStatusFeedTextInput,
    RunStartedFeedTextInput, RunStatusFeedTextInput, RunWaitingFeedTextInput, RUN_COMPLETED,
    RUN_COMPLETED_NO_ONE_NOTIFIED, RUN_ERROR, RUN_EXECUTING, RUN_SCHEDULED, RUN_STARTED,
    RUN_WAITING,
};
use super::text::DirectPagePager;
use crate::hooks::ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE;
use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_episode_feed::{
    create_alert_episode_feed_item, AlertEpisodeFeedEventType, AlertEpisodeFeedItem,
};
use ou_model_hooks::alert_feed::{create_alert_feed_item, AlertFeedEventType, AlertFeedItem};
use ou_model_hooks::feed::{BLUE_500, GREEN_500, RED_500, YELLOW_500};
use ou_model_hooks::incident_episode_feed::{
    create_incident_episode_feed_item, IncidentEpisodeFeedEventType, IncidentEpisodeFeedItem,
};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, IncidentFeedEventType, IncidentFeedItem,
};
use ou_model_hooks::js;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What became of a run, for its record's feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFeedNews {
    /// The run was written for the first time (`onCreateSuccess`): a policy's run started
    /// paging, or waits to.
    Created,
    /// A run that waited started paging (`startWaitingRun`).
    StartedFromWaiting,
    /// A scheduled run started paging. Told only of a run that waited and was started before
    /// its moment (its `pagingStartedEarlyReason` says why): a run scheduled from the start
    /// said so as it was created.
    ScheduledRunStarted,
    /// Its status was written (`onUpdateSuccess`): how it ended, when that is news.
    StatusWritten,
}

/// What a run's entries are written from (`addRunStatusToFeed`'s select).
#[derive(Debug, Clone)]
struct RunForFeed {
    project_id: Uuid,
    /// The policy, when it names one that is not deleted: its id and name.
    policy: Option<(Uuid, String)>,
    /// It names a policy (`!isOnCallDirectPage`), whether or not the policy is still there.
    names_policy: bool,
    status: Option<String>,
    status_message: Option<String>,
    created_at: Option<DateTime<Utc>>,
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

    /// Who started it by hand (`createdByUserId || triggeredByUserId`).
    fn started_by_user_id(&self) -> Option<Uuid> {
        self.created_by_user_id.or(self.triggered_by_user_id)
    }

    fn status(&self) -> &str {
        self.status.as_deref().unwrap_or_default()
    }
}

/// The run `run_id`, with its policy's name; none when it cannot be read.
async fn find_run_for_feed(pool: &PgPool, run_id: Uuid) -> Option<RunForFeed> {
    let row = sqlx::query(
        r#"SELECT e."projectId", e."status", e."statusMessage", e."createdAt",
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
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return None,
        Err(err) => {
            tracing::error!("Could not read on-call run {run_id} to tell its feed: {err}");
            return None;
        }
    };
    let uuid = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    Some(RunForFeed {
        project_id: uuid("projectId")?,
        policy: uuid("policyId").map(|id| (id, text("policyName").unwrap_or_default())),
        names_policy: row.try_get("namesPolicy").unwrap_or(false),
        status: text("status"),
        status_message: text("statusMessage"),
        created_at: row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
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
    })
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

/// One entry of the run's record's feed (`addToRecordFeed`), as the person who started the run
/// when one did, at `posted_at` when given.
async fn write_run_entry(
    deps: PagingFeedDeps<'_>,
    run: &RunForFeed,
    markdown: &str,
    color: &str,
    user_id: Option<Uuid>,
    posted_at: Option<DateTime<Utc>>,
) {
    let project = run.project_id.to_string();
    let user = user_id.map(|id| id.to_string());
    if let Some(incident_id) = run.incident_id {
        let mut item = IncidentFeedItem::new(
            &incident_id.to_string(),
            &project,
            IncidentFeedEventType::ON_CALL_POLICY,
            markdown,
        )
        .display_color(color);
        if let Some(user) = user.as_deref() {
            item = item.user(user);
        }
        if let Some(at) = posted_at {
            item = item.posted_at(at);
        }
        let _ = create_incident_feed_item(deps.service, item).await;
    }
    if let Some(alert_id) = run.alert_id {
        let mut item = AlertFeedItem::new(
            &alert_id.to_string(),
            &project,
            AlertFeedEventType::ON_CALL_POLICY,
            markdown,
        )
        .display_color(color);
        if let Some(user) = user.as_deref() {
            item = item.user(user);
        }
        if let Some(at) = posted_at {
            item = item.posted_at(at);
        }
        let _ = create_alert_feed_item(deps.service, item).await;
    }
    if let Some(episode_id) = run.alert_episode_id {
        let mut item = AlertEpisodeFeedItem::new(
            &episode_id.to_string(),
            &project,
            AlertEpisodeFeedEventType::ON_CALL_POLICY,
            markdown,
        )
        .display_color(color);
        if let Some(user) = user.as_deref() {
            item = item.user(user);
        }
        if let Some(at) = posted_at {
            item = item.posted_at(at);
        }
        let _ = create_alert_episode_feed_item(deps.service, item).await;
    }
    if let Some(episode_id) = run.incident_episode_id {
        let mut item = IncidentEpisodeFeedItem::new(
            &episode_id.to_string(),
            &project,
            IncidentEpisodeFeedEventType::ON_CALL_POLICY,
            markdown,
        )
        .display_color(color);
        if let Some(user) = user.as_deref() {
            item = item.user(user);
        }
        if let Some(at) = posted_at {
            item = item.posted_at(at);
        }
        let _ = create_incident_episode_feed_item(deps.service, item).await;
    }
}

/// A policy's run, as it was created (`onCreateSuccess`): that it started paging, or that it
/// waits to and why, posted at the moment it was created. An archived policy's run, which
/// paged nobody and says why, says nothing more.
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
    let started_by = run.started_by_user_id();
    let workflow_name = run.workflow_name.clone();
    let (markdown, color) = if run.status() == RUN_WAITING {
        let markdown = run_waiting_markdown(&RunWaitingFeedTextInput {
            policy_link: link,
            is_started_by_someone: started_by.is_some(),
            started_by_workflow_name: workflow_name,
            waiting_message: run.status_message.clone(),
            is_observer_page: run.is_observer_page,
        });
        (markdown, BLUE_500)
    } else {
        let markdown = run_started_markdown(&RunStartedFeedTextInput {
            policy_link: link,
            is_started_by_someone: started_by.is_some(),
            started_by_workflow_name: workflow_name,
            started_early_reason: None,
            is_observer_page: run.is_observer_page,
        });
        (markdown, YELLOW_500)
    };
    write_run_entry(deps, run, &markdown, color, started_by, run.created_at).await;
}

/// A run that waited, starting to page (`startWaitingRun`): by OneUptime, credited to nobody,
/// with why it started before its moment when it did.
async fn tell_started_from_waiting(deps: PagingFeedDeps<'_>, run: &RunForFeed) {
    if !run.has_start_entry() {
        return;
    }
    let Some(link) = policy_link(deps, run) else {
        return;
    };
    let markdown = run_started_markdown(&RunStartedFeedTextInput {
        policy_link: link,
        is_started_by_someone: false,
        started_by_workflow_name: None,
        started_early_reason: run.started_early_reason.clone(),
        is_observer_page: run.is_observer_page,
    });
    write_run_entry(deps, run, &markdown, YELLOW_500, None, None).await;
}

/// The run's status as an entry of its record's feed (`addRunStatusToFeed`): how it ended, and
/// why when that adds something. A direct page names who started it; a policy's run whose
/// policy is gone says nothing.
async fn tell_status(deps: PagingFeedDeps<'_>, run: &RunForFeed) {
    let status = run.status();
    if !is_run_status_feed_news(Some(status)) {
        return;
    }
    let markdown = if run.names_policy {
        let Some(link) = policy_link(deps, run) else {
            return;
        };
        run_status_markdown(&RunStatusFeedTextInput {
            status: status.to_string(),
            policy_link: link,
            status_message: run.status_message.clone(),
        })
    } else {
        // Who started the page (`getDirectPagePager`): the workflow, by the name the run
        // recorded, or the person, as a link to them.
        let workflow_name = run
            .workflow_name
            .clone()
            .filter(|name| !js::trim(name).is_empty());
        let started_by_user = match (&workflow_name, run.triggered_by_user_id) {
            (None, Some(user_id)) => person(deps, user_id, run.project_id).await,
            _ => None,
        };
        direct_page_status_markdown(&DirectPageStatusFeedTextInput {
            status: status.to_string(),
            pager: DirectPagePager {
                workflow_name,
                started_by_user,
            },
            status_message: run.status_message.clone(),
        })
    };
    write_run_entry(deps, run, &markdown, run_status_color(status), None, None).await;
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
        RunFeedNews::StatusWritten => tell_status(deps, &run).await,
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
        assert_eq!(run_status_color(RUN_COMPLETED), GREEN_500);
        assert_eq!(run_status_color(RUN_COMPLETED_NO_ONE_NOTIFIED), YELLOW_500);
        assert_eq!(run_status_color(RUN_ERROR), RED_500);
        assert_eq!(run_status_color("Other"), BLUE_500);
    }
}
