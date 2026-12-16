//! `RecordCreatedFollowUp` queue consumer (`QueueName::RecordCreatedFollowUp`).
//!
//! Handles all three job types on `QueueName::RecordCreatedFollowUp`:
//! - `"RecordCreatedFollowUp"`: ensures initial state timeline & created feed entry
//!   exist for new `Incident`, `Alert`, `IncidentEpisode`, or `AlertEpisode` records.
//! - `"RecordStateChangeFollowUp"`: drains staged state-change feed posts (from
//!   Valkey sorted set or payload) into the record's feed table in PostgreSQL.
//! - `"EpisodeMembersAddedPost"`: writes a single consolidated members-added feed
//!   entry for an `IncidentEpisode` or `AlertEpisode` and updates its timestamp.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::interfaces::LuaInterface;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

/// Job name for post-create follow-up work on incidents, alerts, and episodes.
pub const RECORD_CREATED_FOLLOW_UP_JOB: &str = "RecordCreatedFollowUp";
/// Job name for deferred state-change feed/workspace posting.
pub const RECORD_STATE_CHANGE_FOLLOW_UP_JOB: &str = "RecordStateChangeFollowUp";
/// Job name for consolidated episode member-added feed posting.
pub const EPISODE_MEMBERS_ADDED_POST_JOB: &str = "EpisodeMembersAddedPost";

const STATE_CHANGE_LINE_PREFIX: &str = "record-state-change-follow-up:line:";
const EPISODE_MEMBERS_LINE_PREFIX: &str = "episode-members-added-post:line:";
const DEFAULT_FEED_COLOR: &str = "#000000";
const ZRANGE_LUA: &str = "return redis.call('ZRANGE', KEYS[1], 0, tonumber(ARGV[1]))";
const ZREM_LUA: &str = "return redis.call('ZREM', KEYS[1], unpack(ARGV))";

/// Which handler variant on `QueueName::RecordCreatedFollowUp` to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUpHandlerKind {
    /// Post-create follow-up (`RecordCreatedFollowUp`).
    RecordCreated,
    /// Deferred state-change feed posting (`RecordStateChangeFollowUp`).
    RecordStateChange,
    /// Consolidated episode member-added feed posting (`EpisodeMembersAddedPost`).
    EpisodeMembersAdded,
}

/// Queue consumer for `QueueName::RecordCreatedFollowUp`.
#[derive(Debug, Clone)]
pub struct RecordCreatedFollowUpConsumer {
    deps: ExecutorDeps,
    kind: FollowUpHandlerKind,
}

impl RecordCreatedFollowUpConsumer {
    /// Creates a consumer for `kind` backed by `deps`.
    pub fn new(deps: ExecutorDeps, kind: FollowUpHandlerKind) -> Self {
        Self { deps, kind }
    }
}

#[async_trait]
impl WorkerJobHandler for RecordCreatedFollowUpConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_data(&ctx.payload);
        match self.kind {
            FollowUpHandlerKind::RecordCreated => {
                handle_record_created_follow_up(&self.deps, data).await
            }
            FollowUpHandlerKind::RecordStateChange => {
                handle_record_state_change_follow_up(&self.deps, data).await
            }
            FollowUpHandlerKind::EpisodeMembersAdded => {
                handle_episode_members_added_post(&self.deps, data).await
            }
        }
    }
}

fn unwrap_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}

fn parse_uuid(data: &Value, keys: &[&str]) -> Option<Uuid> {
    for key in keys {
        if let Some(id) = data
            .get(*key)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            return Some(id);
        }
    }
    None
}

async fn handle_record_created_follow_up(
    deps: &ExecutorDeps,
    data: &Value,
) -> Result<(), HandlerError> {
    let Some(record_type) = data.get("recordType").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(record_id) = parse_uuid(
        data,
        &[
            "recordId",
            "incidentId",
            "alertId",
            "incidentEpisodeId",
            "alertEpisodeId",
        ],
    ) else {
        return Ok(());
    };

    let now = Utc::now();
    match record_type {
        "Incident" => {
            let row = sqlx::query(
                r#"SELECT "projectId", "title", "currentIncidentStateId"
                   FROM "Incident"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            let Some(row) = row else {
                return Ok(());
            };
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let title: String = row.try_get("title").map_err(failed)?;
            let state_id: Uuid = row.try_get("currentIncidentStateId").map_err(failed)?;

            let has_timeline: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentStateTimeline"
                       WHERE "incidentId" = $1 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_timeline {
                sqlx::query(
                    r#"INSERT INTO "IncidentStateTimeline"
                       ("_id", "version", "projectId", "incidentId", "incidentStateId",
                        "startsAt", "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                        "subscriberNotificationStatus")
                       VALUES ($1, 1, $2, $3, $4, $5, FALSE, FALSE, 'Skipped')"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(state_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            let has_feed: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentFeed"
                       WHERE "incidentId" = $1
                         AND "incidentFeedEventType" = 'IncidentCreated'
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_feed {
                sqlx::query(
                    r#"INSERT INTO "IncidentFeed"
                       ("_id", "version", "projectId", "incidentId",
                        "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "postedAt")
                       VALUES ($1, 1, $2, $3, $4, 'IncidentCreated', $5, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(format!("Incident **{title}** was created."))
                .bind(DEFAULT_FEED_COLOR)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            if let Some(starter) = &deps.on_call_policy_starter {
                starter
                    .start_policies_for_record("Incident", project_id, record_id)
                    .await
                    .map_err(failed)?;
            }
        }
        "Alert" => {
            let row = sqlx::query(
                r#"SELECT "projectId", "title", "currentAlertStateId"
                   FROM "Alert"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            let Some(row) = row else {
                return Ok(());
            };
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let title: String = row.try_get("title").map_err(failed)?;
            let state_id: Uuid = row.try_get("currentAlertStateId").map_err(failed)?;

            let has_timeline: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AlertStateTimeline"
                       WHERE "alertId" = $1 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_timeline {
                sqlx::query(
                    r#"INSERT INTO "AlertStateTimeline"
                       ("_id", "version", "projectId", "alertId", "alertStateId",
                        "startsAt", "isOwnerNotified")
                       VALUES ($1, 1, $2, $3, $4, $5, FALSE)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(state_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            let has_feed: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AlertFeed"
                       WHERE "alertId" = $1
                         AND "alertFeedEventType" = 'AlertCreated'
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_feed {
                sqlx::query(
                    r#"INSERT INTO "AlertFeed"
                       ("_id", "version", "projectId", "alertId",
                        "feedInfoInMarkdown", "alertFeedEventType", "displayColor", "postedAt")
                       VALUES ($1, 1, $2, $3, $4, 'AlertCreated', $5, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(format!("Alert **{title}** was created."))
                .bind(DEFAULT_FEED_COLOR)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            if let Some(starter) = &deps.on_call_policy_starter {
                starter
                    .start_policies_for_record("Alert", project_id, record_id)
                    .await
                    .map_err(failed)?;
            }
        }
        "IncidentEpisode" => {
            let row = sqlx::query(
                r#"SELECT "projectId", "title", "currentIncidentStateId"
                   FROM "IncidentEpisode"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            let Some(row) = row else {
                return Ok(());
            };
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let title: String = row.try_get("title").map_err(failed)?;
            let state_id: Uuid = row.try_get("currentIncidentStateId").map_err(failed)?;

            let has_timeline: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentEpisodeStateTimeline"
                       WHERE "incidentEpisodeId" = $1 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_timeline {
                sqlx::query(
                    r#"INSERT INTO "IncidentEpisodeStateTimeline"
                       ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId",
                        "startsAt", "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                        "subscriberNotificationStatus")
                       VALUES ($1, 1, $2, $3, $4, $5, FALSE, FALSE, 'Skipped')"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(state_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            let has_feed: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentEpisodeFeed"
                       WHERE "incidentEpisodeId" = $1
                         AND "incidentEpisodeFeedEventType" = 'EpisodeCreated'
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_feed {
                sqlx::query(
                    r#"INSERT INTO "IncidentEpisodeFeed"
                       ("_id", "version", "projectId", "incidentEpisodeId",
                        "feedInfoInMarkdown", "incidentEpisodeFeedEventType",
                        "displayColor", "postedAt")
                       VALUES ($1, 1, $2, $3, $4, 'EpisodeCreated', $5, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(format!("Incident episode **{title}** was created."))
                .bind(DEFAULT_FEED_COLOR)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            if let Some(starter) = &deps.on_call_policy_starter {
                starter
                    .start_policies_for_record("IncidentEpisode", project_id, record_id)
                    .await
                    .map_err(failed)?;
            }
        }
        "AlertEpisode" => {
            let row = sqlx::query(
                r#"SELECT "projectId", "title", "currentAlertStateId"
                   FROM "AlertEpisode"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            let Some(row) = row else {
                return Ok(());
            };
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let title: String = row.try_get("title").map_err(failed)?;
            let state_id: Uuid = row.try_get("currentAlertStateId").map_err(failed)?;

            let has_timeline: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AlertEpisodeStateTimeline"
                       WHERE "alertEpisodeId" = $1 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_timeline {
                sqlx::query(
                    r#"INSERT INTO "AlertEpisodeStateTimeline"
                       ("_id", "version", "projectId", "alertEpisodeId", "alertStateId",
                        "startsAt", "isOwnerNotified")
                       VALUES ($1, 1, $2, $3, $4, $5, FALSE)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(state_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            let has_feed: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AlertEpisodeFeed"
                       WHERE "alertEpisodeId" = $1
                         AND "alertEpisodeFeedEventType" = 'EpisodeCreated'
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(record_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if !has_feed {
                sqlx::query(
                    r#"INSERT INTO "AlertEpisodeFeed"
                       ("_id", "version", "projectId", "alertEpisodeId",
                        "feedInfoInMarkdown", "alertEpisodeFeedEventType",
                        "displayColor", "postedAt")
                       VALUES ($1, 1, $2, $3, $4, 'EpisodeCreated', $5, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(record_id)
                .bind(format!("Alert episode **{title}** was created."))
                .bind(DEFAULT_FEED_COLOR)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }

            if let Some(starter) = &deps.on_call_policy_starter {
                starter
                    .start_policies_for_record("AlertEpisode", project_id, record_id)
                    .await
                    .map_err(failed)?;
            }
        }
        _ => {}
    }

    Ok(())
}

async fn handle_record_state_change_follow_up(
    deps: &ExecutorDeps,
    data: &Value,
) -> Result<(), HandlerError> {
    let Some(record_type) = data.get("recordType").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(record_id) = parse_uuid(data, &["recordId", "incidentId", "alertId"]) else {
        return Ok(());
    };
    let project_id = parse_uuid(data, &["projectId"]);

    // Drain any staged state changes from Valkey sorted set if present.
    let mut posts: Vec<Value> = Vec::new();
    let mut valkey_members: Vec<String> = Vec::new();
    let line_key = format!(
        "{STATE_CHANGE_LINE_PREFIX}{record_type}:{}",
        record_id.to_string().to_lowercase()
    );
    if let Some(valkey) = &deps.valkey {
        let members: Vec<String> = valkey
            .client()
            .eval(ZRANGE_LUA, vec![line_key.as_str()], vec!["99"])
            .await
            .unwrap_or_default();
        for member in members {
            if let Ok(parsed) = serde_json::from_str::<Value>(&member) {
                posts.push(parsed);
            }
            valkey_members.push(member);
        }
    }

    if posts.is_empty() {
        if let Some(inline_post) = data.get("post").filter(|v| v.is_object()) {
            posts.push(inline_post.clone());
        } else {
            posts.push(serde_json::json!({
                "feedInfoInMarkdown": data
                    .get("feedInfoInMarkdown")
                    .and_then(Value::as_str)
                    .unwrap_or("State changed."),
                "displayColor": data
                    .get("displayColor")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_FEED_COLOR),
            }));
        }
    }

    for entry in &posts {
        let post_obj = entry.get("post").unwrap_or(entry);
        let markdown = post_obj
            .get("feedInfoInMarkdown")
            .and_then(Value::as_str)
            .unwrap_or("State changed.");
        let color = post_obj
            .get("displayColor")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_FEED_COLOR);
        let posted_at = post_obj
            .get("postedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);

        match record_type {
            "Incident" => {
                let resolved_project = match project_id {
                    Some(pid) => Some(pid),
                    None => sqlx::query_scalar(
                        r#"SELECT "projectId" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(record_id)
                    .fetch_optional(&deps.pool)
                    .await
                    .map_err(failed)?,
                };
                if let Some(pid) = resolved_project {
                    sqlx::query(
                        r#"INSERT INTO "IncidentFeed"
                           ("_id", "version", "projectId", "incidentId",
                            "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "postedAt")
                           VALUES ($1, 1, $2, $3, $4, 'IncidentStateChanged', $5, $6)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(pid)
                    .bind(record_id)
                    .bind(markdown)
                    .bind(color)
                    .bind(posted_at)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                }
            }
            "Alert" => {
                let resolved_project = match project_id {
                    Some(pid) => Some(pid),
                    None => sqlx::query_scalar(
                        r#"SELECT "projectId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(record_id)
                    .fetch_optional(&deps.pool)
                    .await
                    .map_err(failed)?,
                };
                if let Some(pid) = resolved_project {
                    sqlx::query(
                        r#"INSERT INTO "AlertFeed"
                           ("_id", "version", "projectId", "alertId",
                            "feedInfoInMarkdown", "alertFeedEventType", "displayColor", "postedAt")
                           VALUES ($1, 1, $2, $3, $4, 'AlertStateChanged', $5, $6)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(pid)
                    .bind(record_id)
                    .bind(markdown)
                    .bind(color)
                    .bind(posted_at)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                }
            }
            _ => {}
        }
    }

    if !valkey_members.is_empty() {
        if let Some(valkey) = &deps.valkey {
            let _: Result<i64, _> = valkey
                .client()
                .eval(ZREM_LUA, vec![line_key.as_str()], valkey_members)
                .await;
        }
    }

    Ok(())
}

async fn handle_episode_members_added_post(
    deps: &ExecutorDeps,
    data: &Value,
) -> Result<(), HandlerError> {
    let member_type = data
        .get("memberType")
        .or_else(|| data.get("recordType"))
        .and_then(Value::as_str)
        .unwrap_or("Alert");
    let Some(episode_id) = parse_uuid(
        data,
        &[
            "episodeId",
            "incidentEpisodeId",
            "alertEpisodeId",
            "recordId",
        ],
    ) else {
        return Ok(());
    };

    let line_key = format!(
        "{EPISODE_MEMBERS_LINE_PREFIX}{member_type}:{}",
        episode_id.to_string().to_lowercase()
    );
    let mut member_ids: Vec<String> = Vec::new();
    let mut drained_from_valkey = false;
    if let Some(valkey) = &deps.valkey {
        let members: Vec<String> = valkey
            .client()
            .eval(ZRANGE_LUA, vec![line_key.as_str()], vec!["999"])
            .await
            .unwrap_or_default();
        if !members.is_empty() {
            member_ids = members;
            drained_from_valkey = true;
        }
    }
    if member_ids.is_empty() {
        if let Some(arr) = data.get("recordIds").and_then(Value::as_array) {
            member_ids = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
    }

    let now = Utc::now();
    let added_count = member_ids.len().max(1);

    match member_type {
        "Incident" | "IncidentEpisode" => {
            let project_id: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "projectId" FROM "IncidentEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(episode_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            let Some(pid) = project_id else {
                return Ok(());
            };
            sqlx::query(
                r#"INSERT INTO "IncidentEpisodeFeed"
                   ("_id", "version", "projectId", "incidentEpisodeId",
                    "feedInfoInMarkdown", "incidentEpisodeFeedEventType",
                    "displayColor", "postedAt")
                   VALUES ($1, 1, $2, $3, $4, 'IncidentAdded', $5, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(episode_id)
            .bind(format!("Added {added_count} incident(s) to this episode."))
            .bind(DEFAULT_FEED_COLOR)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            sqlx::query(
                r#"UPDATE "IncidentEpisode"
                   SET "lastIncidentAddedAt" = $2,
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(episode_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
        _ => {
            let project_id: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "projectId" FROM "AlertEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(episode_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            let Some(pid) = project_id else {
                return Ok(());
            };
            sqlx::query(
                r#"INSERT INTO "AlertEpisodeFeed"
                   ("_id", "version", "projectId", "alertEpisodeId",
                    "feedInfoInMarkdown", "alertEpisodeFeedEventType",
                    "displayColor", "postedAt")
                   VALUES ($1, 1, $2, $3, $4, 'AlertAdded', $5, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(episode_id)
            .bind(format!("Added {added_count} alert(s) to this episode."))
            .bind(DEFAULT_FEED_COLOR)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            sqlx::query(
                r#"UPDATE "AlertEpisode"
                   SET "lastAlertAddedAt" = $2,
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(episode_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
    }

    if drained_from_valkey {
        if let Some(valkey) = &deps.valkey {
            let _: Result<i64, _> = valkey
                .client()
                .eval(ZREM_LUA, vec![line_key.as_str()], member_ids)
                .await;
        }
    }

    Ok(())
}
