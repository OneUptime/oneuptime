//! An alert whose grouping rule pages for its episode instead of each alert
//! (`suppressAlertNotifications`): none of its own policies runs, and its feed says which rule
//! skipped them (Node's `AlertService.executeAlertOnCallDutyPoliciesAsync` with a suppression).

use super::created_handled::{has_on_call_entry, tell_that_no_one_was_paged};
use super::{schedule_on_call_policies_with_clock, tell_on_call_rules, Occasion};
use crate::escalation::TriggeredRecordKind;
use crate::pg::pg_err;
use crate::state::{DomainError, SystemClock};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::feed::GRAY_500;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What the entry in the feed opens with, by which a later run finds it.
const NOTIFICATIONS_SUPPRESSED_FEED_TITLE: &str = "Alert notifications suppressed";
/// What the entry calls a rule that has no name, or is gone by now.
const UNNAMED_RULE: &str = "Alert Grouping Rule";

/// The name of the grouping rule that put an alert in an episode and pages for the episode
/// instead of the alert; `None` when no such rule did, or when the episode was resolved before
/// the alert joined it and could not be reopened: it pages nobody. Only grouping writes down which
/// rule a membership is from, so an alert that a person added to such an episode is not one of
/// these.
async fn suppressing_rule(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Option<String>, DomainError> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF(rule."name", ''), $3)
           FROM "AlertEpisodeMember" member
           JOIN "AlertGroupingRule" rule ON rule."_id" = member."matchedRuleId"
           JOIN "AlertEpisode" episode
             ON episode."_id" = member."alertEpisodeId" AND episode."deletedAt" IS NULL
           WHERE member."projectId" = $1 AND member."alertId" = $2 AND member."deletedAt" IS NULL
             AND rule."suppressAlertNotifications" AND rule."deletedAt" IS NULL
             AND (episode."resolvedAt" IS NULL OR episode."resolvedAt" > member."addedAt")
           ORDER BY member."createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .bind(UNNAMED_RULE)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

/// Whether an alert's grouping rule pages for its episode instead of the alert.
pub(crate) async fn is_paged_by_episode(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<bool, DomainError> {
    Ok(suppressing_rule(pool, project_id, alert_id)
        .await?
        .is_some())
}

/// Leaves the pages of an alert to its episode. Its policies count as started, so that nothing
/// starts them later, and the feed of an alert that has any says once why none of them ran: for
/// one that was created already acknowledged or resolved, that is the reason. One that paged for
/// itself, as it could not be grouped at first, says nothing of it. Its `creator`, who is made
/// its owner once its create returns, counts as one already.
pub(crate) async fn leave_paging_to_episode(
    service: &PgService,
    feeds: &RecordFeeds,
    pool: &PgPool,
    (project_id, alert_id): (Uuid, Uuid),
    creator: Option<Uuid>,
) -> Result<(), DomainError> {
    let (kind, alert) = (TriggeredRecordKind::Alert, (project_id, alert_id));
    let left = schedule_on_call_policies_with_clock(
        pool,
        kind,
        alert,
        creator,
        Arc::new(SystemClock),
        Occasion::PagesNobody,
    )
    .await?;
    if left.responder_policy_ids.is_empty() && left.observer_policy_ids.is_empty() {
        return Ok(());
    }
    tell_on_call_rules(pool, service, kind, alert, &left.rules_did).await;
    if left.created_handled_as.is_some() {
        return tell_that_no_one_was_paged(pool, service, kind, alert, &left).await;
    }
    // Started by an earlier run, which may have ended before it wrote the entry.
    let words = NOTIFICATIONS_SUPPRESSED_FEED_TITLE;
    if !left.claimed_start
        && (has_on_call_entry(pool, kind, alert, words).await?
            || has_run(pool, project_id, alert_id).await?)
    {
        return Ok(());
    }
    let rule = suppressing_rule(pool, project_id, alert_id)
        .await?
        .unwrap_or_else(|| UNNAMED_RULE.to_string());
    let opening = format!(
        "🔕 **{NOTIFICATIONS_SUPPRESSED_FEED_TITLE}:** On-call paging and individual alert \
         notifications were skipped because grouping rule **"
    );
    let markdown = FeedMarkdown::template(
        &[&opening, "** grouped this alert into an episode."],
        &[MarkdownArg::Text(&rule)],
    )
    .into_string();
    let record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Alert,
        alert_id.to_string(),
    );
    let entry =
        RecordEntry::new(AlertFeedEventType::ON_CALL_POLICY.as_str(), markdown).color(GRAY_500);
    feeds.write_checked(service, &record, entry).await?;
    Ok(())
}

/// Whether a policy ran for the alert itself.
async fn has_run(pool: &PgPool, project_id: Uuid, alert_id: Uuid) -> Result<bool, DomainError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "OnCallDutyPolicyExecutionLog"
               WHERE "projectId" = $1 AND "triggeredByAlertId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_one(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn soft_deleted_episode_does_not_suppress_alert_paging(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let rule_id = Uuid::new_v4();
        let episode_id = Uuid::new_v4();
        let alert_id = Uuid::new_v4();
        let member_id = Uuid::new_v4();
        let suffix = project_id.simple().to_string();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Quiet Alerts', $2)"#,
        )
        .bind(project_id)
        .bind(format!("qa-{suffix}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
               VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1)"#,
        )
        .bind(state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .bind(format!("sev-{suffix}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "isEnabled", "suppressAlertNotifications")
               VALUES ($1, 1, $2, 'Suppress Rule', true, true)"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, 'Episode 1', $3, $4)"#,
        )
        .bind(episode_id)
        .bind(project_id)
        .bind(state_id)
        .bind(severity_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, 'Alert 1', $3, $4)"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .bind(state_id)
        .bind(severity_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertEpisodeMember" ("_id", "version", "projectId", "alertEpisodeId", "alertId", "matchedRuleId", "addedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW())"#,
        )
        .bind(member_id)
        .bind(project_id)
        .bind(episode_id)
        .bind(alert_id)
        .bind(rule_id)
        .execute(&pool)
        .await?;

        assert!(
            is_paged_by_episode(&pool, project_id, alert_id).await?,
            "active episode should suppress alert notifications"
        );

        sqlx::query(r#"UPDATE "AlertEpisode" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(episode_id)
            .execute(&pool)
            .await?;

        assert!(
            !is_paged_by_episode(&pool, project_id, alert_id).await?,
            "soft-deleted episode must not suppress alert notifications"
        );
        Ok(())
    }
}
