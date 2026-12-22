//! Workspace summaries (Node's `WorkspaceNotificationSummaryService`,
//! `WorkspaceSummarySetup`, `WorkspaceSummaryWindowTally` and the
//! `WorkspaceNotificationSummary:SendSummary` job): a project's incidents, alerts or their
//! episodes of the last days, as the summary's type, items and filters ask, posted in each
//! of its Slack, Microsoft Teams, Mattermost or Matrix channels on its schedule, with a
//! Notification Log per channel.
//!
//! - The job ([`SummarySender::send_due_summaries`]) sends each summary that is due, moving
//!   its next send on first - on the summary's own clock, [`report_schedule`] - and puts it
//!   back when the send failed for a passing reason; a summary that cannot be sent as it is
//!   set up is left moved on, and its log says why.
//! - "Send Test Now" (`POST /workspace-notification-summary/test/:id`) sends one at once, and
//!   is refused - with what became of the test in each channel - when a channel did not get
//!   it.
//!
//! A scheduled send that a channel did not get does not fail: the channel's log says why, and
//! `lastSentAt` moves only when a channel got it.

mod content;

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{InteractionProps, PgService};
use ou_model_hooks::report_schedule;
use ou_notifications::workspace_bot_posts::{BotPost, WorkspaceBotPosts};
use ou_notifications::workspace_channel_posts::{as_sentences, NoTeam};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::executors::support::table;

pub use ou_notifications::workspace_channel_posts::{ChannelResult, SEND_FAILED_REASON};

pub use content::{
    build_summary_blocks, format_date, format_duration, items, SummaryContent, SummaryFilters,
    SummaryKind, SUMMARY_LIST_LIMIT,
};

/// `WORKSPACE_SUMMARY_NO_PROJECT_REASON`.
pub const NO_PROJECT_REASON: &str = "Summary project ID not found";
/// `WORKSPACE_SUMMARY_NO_CHANNELS_REASON`.
pub const NO_CHANNELS_REASON: &str = "The summary has no channel to post in.";
/// `WORKSPACE_SUMMARY_NO_ITEMS_REASON`.
pub const NO_ITEMS_REASON: &str = "The summary has no items picked under What to Include.";

/// The days a summary covers when it says none it can (`DEFAULT_LOOKBACK_DAYS`).
pub const DEFAULT_LOOKBACK_DAYS: i64 = 7;
/// The most days a summary covers (`MAX_LOOKBACK_DAYS`).
pub const MAX_LOOKBACK_DAYS: i64 = 365;

/// The longest status message a Notification Log keeps (`ColumnLength.LongText`).
const LOG_TEXT_LIMIT: usize = 500;

/// How many due summaries are read at a time (`BATCH_SIZE`).
const DUE_BATCH_SIZE: i64 = 500;

/// Texts of a list - or the comma-separated names of one text, for channels -
/// each trimmed, none blank, in their order (`readTexts`).
fn read_texts<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    values
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

/// The channels a summary names: a list's texts, or the names between the
/// commas of one text (`WorkspaceSummarySetup.readChannelNames`).
pub fn read_channel_names(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => read_texts(text.split(',')),
        Some(Value::Array(values)) => read_texts(values.iter().filter_map(Value::as_str)),
        _ => Vec::new(),
    }
}

/// What a summary includes: a list's texts, or one text as one item
/// (`WorkspaceSummarySetup.readSummaryItems`).
pub fn read_summary_items(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => read_texts(std::iter::once(text.as_str())),
        Some(Value::Array(values)) => read_texts(values.iter().filter_map(Value::as_str)),
        _ => Vec::new(),
    }
}

/// The days a stored summary covers (`getLookbackDays`): its own, a year at
/// most, and 7 for one stored with less than a day, or with none.
pub fn lookback_days(value: Option<&Value>) -> i64 {
    let days = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    match days {
        Some(days) if days.fract() == 0.0 && days >= 1.0 => (days as i64).min(MAX_LOOKBACK_DAYS),
        _ => DEFAULT_LOOKBACK_DAYS,
    }
}

/// Why a summary cannot be sent as it is set up, or none
/// (`WorkspaceSummarySetup.getSendProblem`).
pub fn send_problem(
    has_project: bool,
    channel_names: &[String],
    summary_items: &[String],
) -> Option<&'static str> {
    if !has_project {
        Some(NO_PROJECT_REASON)
    } else if channel_names.is_empty() {
        Some(NO_CHANNELS_REASON)
    } else if summary_items.is_empty() {
        Some(NO_ITEMS_REASON)
    } else {
        None
    }
}

/// The channels a summary posts in, each once however it is written - a
/// Slack name with or without its `#`, a Mattermost one with `#` or `~`,
/// in any case (`getChannelNamesToPostIn`).
pub fn channel_names_to_post_in(workspace_type: &str, channel_names: &[String]) -> Vec<String> {
    let mut keys = HashSet::new();
    let mut names = Vec::new();
    for name in channel_names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let mut key = name;
        if workspace_type == "Slack" {
            key = key.strip_prefix('#').unwrap_or(key);
        }
        if workspace_type == "Mattermost" {
            key = key
                .strip_prefix('#')
                .or_else(|| key.strip_prefix('~'))
                .unwrap_or(key);
        }
        if keys.insert(key.to_lowercase()) {
            names.push(name.to_string());
        }
    }
    names
}

// ============================================================================
// Sending
// ============================================================================

/// The test's refusal (`getTestNotPostedMessage`): each channel not posted
/// in, and why.
pub fn test_not_posted_message(results: &[ChannelResult]) -> String {
    let not_posted: Vec<&ChannelResult> = results.iter().filter(|r| !r.is_posted).collect();
    let reason_of = |result: &ChannelResult| {
        as_sentences(&[result
            .reason
            .clone()
            .unwrap_or_else(|| SEND_FAILED_REASON.to_string())])
    };
    if results.len() == 1 && not_posted.len() == 1 {
        return format!(
            "The test summary was not posted in {}. {}",
            not_posted[0].channel_name,
            reason_of(not_posted[0])
        );
    }
    let lead = if not_posted.len() == results.len() {
        format!(
            "The test summary was not posted in any of its {} channels.",
            results.len()
        )
    } else {
        format!(
            "The test summary was not posted in {} of its {} channels.",
            not_posted.len(),
            results.len()
        )
    };
    let reasons: Vec<String> = not_posted.iter().map(|r| reason_of(r)).collect();
    if not_posted.len() == results.len() && reasons.iter().all(|r| r == &reasons[0]) {
        return format!("{lead} {}", reasons[0]);
    }
    let each = not_posted
        .iter()
        .zip(&reasons)
        .map(|(result, reason)| format!("{}: {reason}", result.channel_name))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{lead} {each}")
}

/// Why a summary was not sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SummarySendError {
    /// The summary is not there.
    #[error("Summary not found")]
    NotFound,
    /// It cannot be sent as it is set up (`WorkspaceSummaryNotSendableException`): a scheduled
    /// send is left moved on rather than tried again every minute.
    #[error("{0}")]
    NotSendable(String),
    /// A test a channel did not get (`WorkspaceSummaryTestNotPostedException`).
    #[error("{message}")]
    TestNotPosted {
        /// Each channel not posted in and why, in English.
        message: String,
        /// What became of the test in each channel, for the Dashboard to list.
        channels: Vec<Value>,
    },
    /// Something passing: the database could not be read.
    #[error("{0}")]
    Failed(String),
}

fn db(err: impl std::fmt::Display) -> SummarySendError {
    SummarySendError::Failed(err.to_string())
}

/// A date as a column takes it.
fn iso(at: DateTime<Utc>) -> Value {
    Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Sends workspace summaries: reads them and their window from the database, posts as the
/// project's bot, and writes what happened.
#[derive(Debug, Clone)]
pub struct SummarySender {
    pool: PgPool,
    service: Arc<PgService>,
    posts: WorkspaceBotPosts,
    /// The Dashboard's address, `<protocol>://<host>/dashboard`.
    dashboard_url: String,
}

/// A summary as it is sent.
#[derive(Debug, Clone)]
struct StoredSummary {
    project_id: Option<Uuid>,
    name: String,
    workspace: String,
    summary_type: String,
    channel_names: Vec<String>,
    team_name: String,
    number_of_days: Option<i32>,
    summary_items: Vec<String>,
    filters: SummaryFilters,
    timezone: Option<String>,
}

impl StoredSummary {
    /// "Incident summary \"Weekly\"", as its logs name it.
    fn label(&self) -> String {
        let name = if self.name.is_empty() {
            "Untitled"
        } else {
            &self.name
        };
        format!("{} summary \"{name}\"", self.summary_type)
    }
}

async fn read_summary(
    pool: &PgPool,
    summary_id: Uuid,
) -> Result<Option<StoredSummary>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "projectId", "name", "workspaceType", "summaryType", "channelNames", "teamName",
                  "numberOfDaysOfData", "summaryItems", "filters", "filterCondition", "timezone"
           FROM "WorkspaceNotificationSummary" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(summary_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let text = |column: &str| -> Result<String, sqlx::Error> {
        Ok(row
            .try_get::<Option<String>, _>(column)?
            .unwrap_or_default())
    };
    let json = |column: &str| row.try_get::<Option<Value>, _>(column);
    Ok(Some(StoredSummary {
        project_id: row.try_get("projectId")?,
        name: text("name")?,
        workspace: text("workspaceType")?,
        summary_type: text("summaryType")?,
        channel_names: read_channel_names(json("channelNames")?.as_ref()),
        team_name: text("teamName")?,
        number_of_days: row.try_get("numberOfDaysOfData")?,
        summary_items: read_summary_items(json("summaryItems")?.as_ref()),
        filters: SummaryFilters::read(
            json("filters")?.as_ref(),
            row.try_get::<Option<String>, _>("filterCondition")?
                .as_deref(),
        ),
        timezone: row.try_get("timezone")?,
    }))
}

impl SummarySender {
    /// Sends the summaries of `pool`, read and written through `service` and posted through
    /// `posts`, with links into the Dashboard at `dashboard_url`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        posts: WorkspaceBotPosts,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            service,
            posts,
            dashboard_url: dashboard_url.into(),
        }
    }

    /// Writes a Notification Log of a summary (`createWorkspaceLog`). Best-effort: a log that
    /// cannot be written never turns a summary that was posted into one that failed.
    async fn write_log(
        &self,
        summary: &StoredSummary,
        result: Option<&ChannelResult>,
        status_message: &str,
        message: String,
        user_id: Option<Uuid>,
    ) {
        let Some(project_id) = summary.project_id else {
            return;
        };
        let is_posted = result.is_some_and(|result| result.is_posted);
        let mut log = Map::new();
        log.insert("projectId".into(), json!(project_id.to_string()));
        log.insert("workspaceType".into(), json!(summary.workspace));
        log.insert("actionType".into(), json!("SendMessage"));
        log.insert(
            "status".into(),
            json!(if is_posted { "Success" } else { "Error" }),
        );
        log.insert(
            "statusMessage".into(),
            json!(status_message
                .chars()
                .take(LOG_TEXT_LIMIT)
                .collect::<String>()),
        );
        log.insert("message".into(), json!(message));
        if let Some(result) = result {
            log.insert("channelName".into(), json!(result.channel_name));
            if let Some(id) = &result.channel_id {
                log.insert("channelId".into(), json!(id));
            }
            if let Some(id) = &result.thread_id {
                log.insert("threadId".into(), json!(id));
            }
        }
        if let Some(user_id) = user_id {
            log.insert("userId".into(), json!(user_id.to_string()));
        }
        let written = match table("WorkspaceNotificationLog") {
            Ok(table) => self
                .service
                .create(table, log, &InteractionProps::root(), Vec::new())
                .await
                .map(|_| ())
                .map_err(|err| err.to_string()),
            Err(err) => Err(err),
        };
        if let Err(err) = written {
            tracing::error!(error = %err, "Could not write the Notification Log of a workspace summary.");
        }
    }

    /// Posts a summary in each channel it names, and writes one Notification Log per channel
    /// by what happened to it there (`sendSummary`). A test fails when any channel did not get
    /// it, and its logs name who sent it; a scheduled send does not, and moves `lastSentAt`
    /// only when a channel got it.
    pub async fn send_summary(
        &self,
        summary_id: Uuid,
        test_by: Option<Uuid>,
        is_test: bool,
        now: DateTime<Utc>,
    ) -> Result<Vec<ChannelResult>, SummarySendError> {
        let summary = read_summary(&self.pool, summary_id)
            .await
            .map_err(db)?
            .ok_or(SummarySendError::NotFound)?;
        let channel_names = channel_names_to_post_in(&summary.workspace, &summary.channel_names);
        if let Some(problem) = send_problem(
            summary.project_id.is_some(),
            &channel_names,
            &summary.summary_items,
        ) {
            if !is_test {
                // The project sees why its summary never arrives.
                self.write_log(
                    &summary,
                    None,
                    problem,
                    format!("Failed to send {}", summary.label()),
                    None,
                )
                .await;
            }
            return Err(SummarySendError::NotSendable(problem.to_string()));
        }
        let Some(project_id) = summary.project_id else {
            return Err(SummarySendError::NotSendable(NO_PROJECT_REASON.to_string()));
        };
        let Some(workspace_type) = WorkspaceType::from_value(&summary.workspace) else {
            return Err(SummarySendError::NotSendable(format!(
                "Summaries are not posted in {}.",
                summary.workspace
            )));
        };
        // Node reads every type but the incidents' as alerts'.
        let kind = SummaryKind::parse(&summary.summary_type).unwrap_or(SummaryKind::Alert);
        let days = lookback_days(summary.number_of_days.map(Value::from).as_ref());
        let timezone = summary.timezone.clone().map(Value::String);
        let content = SummaryContent {
            kind,
            project_id,
            items: &summary.summary_items,
            filters: &summary.filters,
            from: now - chrono::Duration::days(days),
            zone: report_schedule::known_zone(&report_schedule::get_timezone(timezone.as_ref())),
            dashboard_url: &self.dashboard_url,
        };
        let blocks = build_summary_blocks(&self.pool, &content, days, now, &summary.name)
            .await
            .map_err(db)?;

        // What stopped every channel before the workspace was asked: the database. A send
        // that reached no channel because of it is made again.
        let mut thrown: Option<String> = None;
        let team = if workspace_type == WorkspaceType::MicrosoftTeams {
            self.posts
                .teams_team_of(project_id, &summary.team_name, "summary")
                .await
                .map_err(|why| match why {
                    NoTeam::Unknown(reason) => reason,
                    NoTeam::Failed(err) => {
                        tracing::error!(%summary_id, error = %err, "Could not find the Microsoft Teams team of a workspace summary.");
                        thrown = Some(err.clone());
                        err
                    }
                })
        } else {
            Ok(Some(summary.team_name.clone()).filter(|team| !team.is_empty()))
        };
        let mut results: Vec<ChannelResult> = Vec::new();
        for channel_name in &channel_names {
            results.push(match &team {
                Err(reason) => ChannelResult::not_posted(channel_name, None, reason.clone()),
                Ok(team_id) => {
                    let response = self
                        .posts
                        .post(
                            project_id,
                            &BotPost {
                                channel_names: std::slice::from_ref(channel_name),
                                team_id: team_id.as_deref(),
                                ..BotPost::new(workspace_type, &blocks)
                            },
                        )
                        .await;
                    ChannelResult::of(channel_name, workspace_type, response)
                }
            });
        }
        let label = summary.label();
        for result in &results {
            let name = &result.channel_name;
            let (status_message, message) = if result.is_posted {
                (
                    if is_test {
                        "Test summary sent successfully"
                    } else {
                        "Summary sent successfully"
                    },
                    format!("{label} sent to channel \"{name}\""),
                )
            } else {
                (
                    result.reason.as_deref().unwrap_or(SEND_FAILED_REASON),
                    format!("Failed to send {label} to channel \"{name}\""),
                )
            };
            self.write_log(
                &summary,
                Some(result),
                status_message,
                message,
                test_by.filter(|_| is_test),
            )
            .await;
        }
        if is_test {
            if results.iter().any(|result| !result.is_posted) {
                return Err(SummarySendError::TestNotPosted {
                    message: test_not_posted_message(&results),
                    channels: results.iter().map(ChannelResult::to_test_json).collect(),
                });
            }
            return Ok(results);
        }
        if !results.iter().any(|result| result.is_posted) {
            return match thrown {
                Some(err) => Err(SummarySendError::Failed(err)),
                None => Ok(results),
            };
        }
        self.write(summary_id, "lastSentAt", now)
            .await
            .map_err(db)?;
        Ok(results)
    }

    /// Writes one date of a summary, as Node's service updates it.
    async fn write(&self, id: Uuid, column: &str, at: DateTime<Utc>) -> Result<(), String> {
        let mut data = Map::new();
        data.insert(column.into(), iso(at));
        self.service
            .update_one_by_id(
                table("WorkspaceNotificationSummary")?,
                id,
                data,
                None,
                &InteractionProps::root(),
            )
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// The job (`WorkspaceNotificationSummary:SendSummary`): every enabled summary that is
    /// due, by id, 500 at a time, while there is time left. Each one's next send is moved on
    /// first, so a summary is never sent twice; one that cannot be sent as it is set up stays
    /// moved on, and one that failed for a passing reason is put back, to be sent again next
    /// minute. How many were sent.
    pub async fn send_due_summaries(
        &self,
        has_time_left: impl Fn() -> bool,
    ) -> Result<u64, String> {
        let mut sent = 0u64;
        let mut after: Option<Uuid> = None;
        while has_time_left() {
            let due = sqlx::query(
                r#"SELECT "_id", "nextSendAt", "recurringInterval", "sendFirstReportAt", "timezone"
                   FROM "WorkspaceNotificationSummary"
                   WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE AND "nextSendAt" < $1
                     AND ($2::uuid IS NULL OR "_id" > $2)
                   ORDER BY "_id" ASC LIMIT $3"#,
            )
            .bind(Utc::now())
            .bind(after)
            .bind(DUE_BATCH_SIZE)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| err.to_string())?;
            for row in &due {
                if !has_time_left() {
                    return Ok(sent);
                }
                let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
                after = Some(id);
                match self.send_due_summary(id, row).await {
                    Ok(()) => sent += 1,
                    Err(err) => {
                        tracing::error!(summary_id = %id, error = %err, "WorkspaceNotificationSummary:SendSummary: Error sending summary");
                    }
                }
            }
            if (due.len() as i64) < DUE_BATCH_SIZE {
                break;
            }
        }
        Ok(sent)
    }

    async fn send_due_summary(&self, id: Uuid, row: &sqlx::postgres::PgRow) -> Result<(), String> {
        let read = |err: sqlx::Error| err.to_string();
        let due_at: DateTime<Utc> = row.try_get("nextSendAt").map_err(read)?;
        let recurring: Option<Value> = row.try_get("recurringInterval").map_err(read)?;
        let first: Option<DateTime<Utc>> = row.try_get("sendFirstReportAt").map_err(read)?;
        let timezone: Option<String> = row.try_get("timezone").map_err(read)?;
        let next = report_schedule::next_send_after_due(
            due_at,
            recurring.as_ref(),
            first.map(report_schedule::date_value).as_ref(),
            timezone.map(Value::String).as_ref(),
            Utc::now(),
        )
        .ok_or("the summary's schedule cannot be read")?;
        self.write(id, "nextSendAt", next).await?;
        match self.send_summary(id, None, false, Utc::now()).await {
            Ok(_) => Ok(()),
            Err(SummarySendError::NotSendable(reason)) => {
                tracing::warn!(
                    "WorkspaceNotificationSummary:SendSummary: Did not send summary {id}, as it cannot be sent as it is set up ({}). It is tried again at its next scheduled send.",
                    reason.trim_end_matches('.')
                );
                Ok(())
            }
            Err(err) => {
                self.write(id, "nextSendAt", due_at).await.map_err(|back| {
                    format!("{err}; its next send could not be put back either: {back}")
                })?;
                Err(err.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_is_posted_once_in_a_channel_however_it_is_written() {
        let names = |workspace: &str, names: &[&str]| {
            let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
            channel_names_to_post_in(workspace, &names)
        };
        assert_eq!(
            names("Slack", &["#ops", "ops", " Ops ", "", "dev"]),
            ["#ops", "dev"]
        );
        assert_eq!(
            names("Mattermost", &["~ops", "#ops", "dev"]),
            ["~ops", "dev"]
        );
        assert_eq!(names("MicrosoftTeams", &["#ops", "ops"]), ["#ops", "ops"]);
    }

    #[test]
    fn a_stored_summary_never_covers_a_window_in_the_future() {
        assert_eq!(lookback_days(Some(&json!(14))), 14);
        assert_eq!(lookback_days(Some(&json!(0))), DEFAULT_LOOKBACK_DAYS);
        assert_eq!(lookback_days(Some(&json!(-3))), DEFAULT_LOOKBACK_DAYS);
        assert_eq!(lookback_days(Some(&json!(4000))), MAX_LOOKBACK_DAYS);
        assert_eq!(lookback_days(Some(&json!(" 30 "))), 30);
        assert_eq!(lookback_days(None), DEFAULT_LOOKBACK_DAYS);
    }

    #[test]
    fn channels_and_items_are_read_however_they_were_stored() {
        assert_eq!(
            read_channel_names(Some(&json!("#ops, dev ,,"))),
            ["#ops", "dev"]
        );
        assert_eq!(read_channel_names(Some(&json!([" ops ", 5, ""]))), ["ops"]);
        assert_eq!(read_summary_items(Some(&json!("All"))), ["All"]);
        assert!(read_summary_items(None).is_empty());
        assert_eq!(send_problem(false, &[], &[]), Some(NO_PROJECT_REASON));
        assert_eq!(send_problem(true, &[], &[]), Some(NO_CHANNELS_REASON));
        assert_eq!(
            send_problem(true, &["ops".to_string()], &[]),
            Some(NO_ITEMS_REASON)
        );
    }

    #[test]
    fn a_refused_test_says_each_channel_and_why_once_when_it_is_one_reason() {
        let posted = ChannelResult {
            channel_name: "ops".to_string(),
            is_posted: true,
            channel_id: Some("C1".to_string()),
            thread_id: Some("1.1".to_string()),
            reason: None,
        };
        let failed =
            |name: &str, reason: &str| ChannelResult::not_posted(name, None, reason.to_string());
        assert_eq!(
            test_not_posted_message(&[failed("ops", "Not found")]),
            "The test summary was not posted in ops. Not found."
        );
        assert_eq!(
            test_not_posted_message(&[posted.clone(), failed("dev", "Archived.")]),
            "The test summary was not posted in 1 of its 2 channels. dev: Archived."
        );
        assert_eq!(
            test_not_posted_message(&[
                failed("ops", "Not connected."),
                failed("dev", "Not connected.")
            ]),
            "The test summary was not posted in any of its 2 channels. Not connected."
        );
        assert_eq!(
            posted.to_test_json(),
            json!({ "channelName": "ops", "isPosted": true })
        );
        assert_eq!(
            failed("dev", "").to_test_json(),
            json!({ "channelName": "dev", "isPosted": false, "reason": SEND_FAILED_REASON })
        );
    }

    #[tokio::test]
    async fn live_pg_workspace_summary_sender_covers_not_found_invalid_slack_and_teams_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "WS", "slug": "ws" }),
        )
        .await?;

        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&pg_service));
        let sender =
            SummarySender::new(pool.clone(), pg_service, posts, "https://ou.test/dashboard");
        let now = Utc::now();

        // 1. Missing summary -> NotFound.
        assert!(matches!(
            sender.send_summary(Uuid::new_v4(), None, false, now).await,
            Err(SummarySendError::NotFound)
        ));

        let recurring = json!({
            "_type": "Recurring",
            "value": {
                "intervalType": "Day",
                "intervalCount": { "_type": "PositiveNumber", "value": 1 }
            }
        });

        // 2. Empty channelNames -> NotSendable + writes failure log row on scheduled send!
        let bad_chan_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "WorkspaceNotificationSummary",
            json!({
                "_id": bad_chan_id,
                "name": "NoChan",
                "workspaceType": "Slack",
                "summaryType": "Incident",
                "recurringInterval": recurring,
                "channelNames": [],
                "summaryItems": ["Total Count"]
            }),
        )
        .await?;
        assert!(matches!(
            sender.send_summary(bad_chan_id, None, false, now).await,
            Err(SummarySendError::NotSendable(_))
        ));

        // 3. Unsupported workspaceType -> NotSendable.
        let bad_ws_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "WorkspaceNotificationSummary",
            json!({
                "_id": bad_ws_id,
                "name": "BadWS",
                "workspaceType": "CarrierPigeon",
                "summaryType": "Incident",
                "recurringInterval": recurring,
                "channelNames": ["ops"],
                "summaryItems": ["Total Count"]
            }),
        )
        .await?;
        assert!(matches!(
            sender.send_summary(bad_ws_id, None, true, now).await,
            Err(SummarySendError::NotSendable(_))
        ));

        // 4. Slack summary with unconfigured auth -> test returns TestNotPosted, scheduled logs failure & returns Ok!
        let slack_sum_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "WorkspaceNotificationSummary",
            json!({
                "_id": slack_sum_id,
                "name": "Weekly Ops",
                "workspaceType": "Slack",
                "summaryType": "Incident",
                "recurringInterval": recurring,
                "channelNames": ["#ops"],
                "summaryItems": ["Total Count"],
                "numberOfDaysOfData": 7
            }),
        )
        .await?;
        assert!(matches!(
            sender
                .send_summary(slack_sum_id, Some(Uuid::new_v4()), true, now)
                .await,
            Err(SummarySendError::TestNotPosted { .. })
        ));
        let sched_res = sender.send_summary(slack_sum_id, None, false, now).await?;
        assert_eq!(sched_res.len(), 1);
        assert!(!sched_res[0].is_posted);

        // 5. Microsoft Teams summary exercises teams_team_of error path!
        let teams_sum_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "WorkspaceNotificationSummary",
            json!({
                "_id": teams_sum_id,
                "name": "Teams Ops",
                "workspaceType": "MicrosoftTeams",
                "teamName": "MissingTeam",
                "summaryType": "Alert",
                "recurringInterval": recurring,
                "channelNames": ["General"],
                "summaryItems": ["Total Count"],
                "numberOfDaysOfData": 7
            }),
        )
        .await?;
        let teams_res = sender.send_summary(teams_sum_id, None, false, now).await?;
        assert_eq!(teams_res.len(), 1);
        assert!(!teams_res[0].is_posted);
        Ok(())
    }
}
