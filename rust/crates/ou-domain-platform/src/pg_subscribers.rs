//! PostgreSQL persistence for `StatusPageSubscriberService` (#14032):
//! full multi-channel subscriber records with encrypted secrets, atomic
//! single-statement idempotent unsubscribe, page/project subscriber policies,
//! private-user email checks, resource validation, and owner email lookup.

use crate::pg_store::{
    failed, id_of, id_text, PgPlatformStore, STORE_UNAVAILABLE_MESSAGE, SYSTEM_ACTOR,
};
use crate::state::{
    NoticeRecipient, StatusPageSubscriberFull, StatusPageSubscriberPolicy,
    StatusPageSubscriberRecord, StoreResult, SubscriberMessageTemplate,
    UnsubscribedSubscriberOutcome,
};
use crate::status_page_subscribers::CONFIRMATION_LINK_TTL_SECS;
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_db_pg::hooks::create_limit::{self, CreateLimit};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::DbError;
use ou_model_hooks::resource_defaults::allowed_email_domains;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// Mirrors Node's `SubscriptionStatusUtil.isSubscriptionActive` (`SubscriptionStatus.ts:44-63`, `A4-T3-10`):
/// `None` (no subscription), `"active"`, `"trialing"`, and `"past_due"` are active;
/// `"canceled"`, `"incomplete"`, `"incomplete_expired"`, `"unpaid"`, `"expired"`, `"paused"` are inactive.
pub(crate) fn is_subscription_status_active(status: Option<&str>) -> bool {
    let Some(raw) = status.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "active" | "trialing" | "past_due"
    )
}

/// Why a limit let no subscriber in, as a visitor is told: in the limit's own words, or that the
/// database cannot be reached.
fn not_added(err: DbError) -> PlatformError {
    match err {
        DbError::BadData(message) => PlatformError::BadData(message),
        // The contact was free when the sign-up looked, so the link that waits for it was sent
        // just now.
        DbError::TooManyRequests(message) => PlatformError::TooManyRequests {
            message,
            retry_after_secs: CONFIRMATION_LINK_TTL_SECS,
        },
        err => {
            tracing::warn!(error = %err, "The platform store could not ask whether there is room for a subscriber.");
            PlatformError::ServiceUnavailable {
                message: STORE_UNAVAILABLE_MESSAGE.to_string(),
                retry_after_secs: None,
            }
        }
    }
}

/// Makes `resource_ids` the resources of its status page that a subscription follows.
async fn write_followed_resources(
    conn: &mut PgConnection,
    subscription: Uuid,
    resource_ids: &[String],
) -> StoreResult<()> {
    sqlx::query(
        r#"DELETE FROM "StatusPageSubscriberStatusPageResource"
           WHERE "statusPageSubscriberId" = $1"#,
    )
    .bind(subscription)
    .execute(&mut *conn)
    .await
    .map_err(failed)?;
    let followed: Vec<Uuid> = resource_ids.iter().filter_map(|id| id_of(id)).collect();
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriberStatusPageResource"
             ("statusPageSubscriberId", "statusPageResourceId")
           SELECT DISTINCT $1::uuid, followed FROM unnest($2::uuid[]) AS followed
           ON CONFLICT DO NOTHING"#,
    )
    .bind(subscription)
    .bind(followed)
    .execute(&mut *conn)
    .await
    .map_err(failed)?;
    Ok(())
}

impl PgPlatformStore {
    fn decrypt_opt(&self, stored: Option<String>) -> Option<String> {
        stored
            .map(|raw| self.decrypted(raw))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn encrypt_opt(&self, plain: Option<&str>) -> Option<String> {
        plain
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| self.encrypted(s))
    }

    fn subscriber_full_of(&self, row: &PgRow) -> Result<StatusPageSubscriberFull, sqlx::Error> {
        let unsubscribe_token = row
            .try_get::<Option<String>, _>("unsubscribeToken")?
            .map(|stored| self.decrypted(stored))
            .unwrap_or_default();
        let event_types_val: Option<Value> = row.try_get("statusPageEventTypes")?;
        let status_page_event_types: Vec<String> = event_types_val
            .and_then(|v| v.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|item| item.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let record = StatusPageSubscriberRecord {
            id: id_text(row, "_id")?,
            status_page_id: id_text(row, "statusPageId")?,
            project_id: id_text(row, "projectId")?,
            subscriber_email: row.try_get("subscriberEmail")?,
            unsubscribe_token,
            is_confirmed: row.try_get("isSubscriptionConfirmed")?,
            is_unsubscribed: row.try_get("isUnsubscribed")?,
            subscribed_resource_ids: row.try_get("resourceIds")?,
        };
        Ok(StatusPageSubscriberFull {
            record,
            subscriber_phone: row.try_get("subscriberPhone")?,
            slack_incoming_webhook_url: self.decrypt_opt(row.try_get("slackIncomingWebhookUrl")?),
            slack_workspace_name: row.try_get("slackWorkspaceName")?,
            microsoft_teams_incoming_webhook_url: self
                .decrypt_opt(row.try_get("microsoftTeamsIncomingWebhookUrl")?),
            microsoft_teams_workspace_name: row.try_get("microsoftTeamsWorkspaceName")?,
            subscriber_webhook: self.decrypt_opt(row.try_get("subscriberWebhook")?),
            subscription_confirmation_token: row.try_get("subscriptionConfirmationToken")?,
            is_added_by_team: row.try_get("isAddedByTeam")?,
            send_you_have_subscribed_message: row.try_get("sendYouHaveSubscribedMessage")?,
            language: row.try_get("language")?,
            created_at: row.try_get("createdAt")?,
            unsubscribed_at: row.try_get("unsubscribedAt")?,
            created_by_user_id: row
                .try_get::<Option<Uuid>, _>("createdByUserId")?
                .map(|u| u.to_string()),
            is_subscribed_to_all_resources: row.try_get("isSubscribedToAllResources")?,
            is_subscribed_to_all_event_types: row.try_get("isSubscribedToAllEventTypes")?,
            status_page_event_types,
            is_subscribed_to_reports: row.try_get("isSubscribedToReports")?,
        })
    }

    pub(crate) async fn pg_get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        let Some(sub_uuid) = id_of(subscriber_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT s."_id", s."statusPageId", s."projectId",
                      s."subscriberEmail", s."subscriberPhone",
                      s."slackIncomingWebhookUrl", s."slackWorkspaceName",
                      s."microsoftTeamsIncomingWebhookUrl", s."microsoftTeamsWorkspaceName",
                      s."subscriberWebhook", s."unsubscribeToken",
                      s."subscriptionConfirmationToken",
                      s."isSubscriptionConfirmed", s."isUnsubscribed",
                      s."isAddedByTeam", s."sendYouHaveSubscribedMessage",
                      s."language", s."createdAt", s."unsubscribedAt",
                      s."createdByUserId", s."isSubscribedToAllResources",
                      s."isSubscribedToAllEventTypes", s."statusPageEventTypes",
                      s."isSubscribedToReports",
                      COALESCE(ARRAY(
                          SELECT r."statusPageResourceId"::text
                          FROM "StatusPageSubscriberStatusPageResource" r
                          WHERE r."statusPageSubscriberId" = s."_id"
                          ORDER BY r."statusPageResourceId" ASC
                      ), ARRAY[]::text[]) AS "resourceIds"
               FROM "StatusPageSubscriber" s
               WHERE s."_id" = $1 AND s."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(sub_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.as_ref()
            .map(|r| self.subscriber_full_of(r))
            .transpose()
            .map_err(failed)
    }

    pub(crate) async fn pg_list_subscribers_with(
        &self,
        status_page_id: &str,
        column: &str,
        contact: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        let Some(page_uuid) = id_of(status_page_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT s."_id", s."statusPageId", s."projectId",
                      s."subscriberEmail", s."subscriberPhone",
                      s."slackIncomingWebhookUrl", s."slackWorkspaceName",
                      s."microsoftTeamsIncomingWebhookUrl", s."microsoftTeamsWorkspaceName",
                      s."subscriberWebhook", s."unsubscribeToken",
                      s."subscriptionConfirmationToken",
                      s."isSubscriptionConfirmed", s."isUnsubscribed",
                      s."isAddedByTeam", s."sendYouHaveSubscribedMessage",
                      s."language", s."createdAt", s."unsubscribedAt",
                      s."createdByUserId", s."isSubscribedToAllResources",
                      s."isSubscribedToAllEventTypes", s."statusPageEventTypes",
                      s."isSubscribedToReports",
                      COALESCE(ARRAY(
                          SELECT r."statusPageResourceId"::text
                          FROM "StatusPageSubscriberStatusPageResource" r
                          WHERE r."statusPageSubscriberId" = s."_id"
                          ORDER BY r."statusPageResourceId" ASC
                      ), ARRAY[]::text[]) AS "resourceIds"
               FROM "StatusPageSubscriber" s
               WHERE s."statusPageId" = $1 AND s."deletedAt" IS NULL
                 AND CASE $2::text
                   WHEN 'subscriberEmail'
                     THEN LOWER(TRIM(s."subscriberEmail")) = LOWER(TRIM($3::text))
                   WHEN 'subscriberPhone'
                     THEN regexp_replace(s."subscriberPhone", '[^0-9]', '', 'g')
                       IN ($4::text, '00' || $4::text)
                   WHEN 'slackWorkspaceName'
                     THEN LOWER(TRIM(s."slackWorkspaceName")) = LOWER(TRIM($3::text))
                   WHEN 'microsoftTeamsWorkspaceName'
                     THEN LOWER(TRIM(s."microsoftTeamsWorkspaceName")) = LOWER(TRIM($3::text))
                   WHEN 'slackIncomingWebhookUrl'
                     THEN s."slackIncomingWebhookUrl" IS NOT NULL
                   WHEN 'microsoftTeamsIncomingWebhookUrl'
                     THEN s."microsoftTeamsIncomingWebhookUrl" IS NOT NULL
                   ELSE s."subscriberWebhook" IS NOT NULL
                 END
               ORDER BY s."createdAt" ASC, s."_id" ASC"#,
        )
        .bind(page_uuid)
        .bind(column)
        .bind(contact)
        .bind(ou_security::subscriber_messages::phone_line(contact))
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|r| self.subscriber_full_of(r))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    }

    pub(crate) async fn pg_upsert_subscriber_full(
        &self,
        sub: StatusPageSubscriberFull,
        limits: &[Arc<dyn CreateLimit>],
        jobs: &[JobWithRecord],
    ) -> StoreResult<()> {
        let (Some(sub_uuid), Some(page_uuid), Some(project_uuid)) = (
            id_of(&sub.record.id),
            id_of(&sub.record.status_page_id),
            id_of(&sub.record.project_id),
        ) else {
            return Ok(());
        };
        let enc_unsub = self.encrypted(&sub.record.unsubscribe_token);
        let enc_slack = self.encrypt_opt(sub.slack_incoming_webhook_url.as_deref());
        let enc_teams = self.encrypt_opt(sub.microsoft_teams_incoming_webhook_url.as_deref());
        let enc_webhook = self.encrypt_opt(sub.subscriber_webhook.as_deref());
        let event_types = Value::Array(
            sub.status_page_event_types
                .iter()
                .map(|s| Value::String(s.clone()))
                .collect(),
        );
        let creator_uuid = sub.created_by_user_id.as_deref().and_then(id_of);
        let created_at = sub.created_at.unwrap_or_else(Utc::now);

        let mut tx = self.pool().begin().await.map_err(failed)?;
        create_limit::decide(limits, &mut tx)
            .await
            .map_err(not_added)?;
        let upsert_result = sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" (
                 "_id", "projectId", "statusPageId",
                 "subscriberEmail", "subscriberPhone",
                 "slackIncomingWebhookUrl", "slackWorkspaceName",
                 "microsoftTeamsIncomingWebhookUrl", "microsoftTeamsWorkspaceName",
                 "subscriberWebhook", "unsubscribeToken",
                 "subscriptionConfirmationToken",
                 "isSubscriptionConfirmed", "isUnsubscribed", "unsubscribedAt",
                 "isAddedByTeam", "sendYouHaveSubscribedMessage",
                 "language", "createdByUserId",
                 "isSubscribedToAllResources", "isSubscribedToAllEventTypes",
                 "statusPageEventTypes", "version", "createdByActorType",
                 "createdAt", "updatedAt", "isSubscribedToReports"
               ) VALUES (
                 $1, $2, $3,
                 $4, $5,
                 $6, $7,
                 $8, $9,
                 $10, $11,
                 $12,
                 $13, $14, $15,
                 $16, $17,
                 $18, $19,
                 $20, $21,
                 $22::jsonb, 1, $23,
                 $24, NOW(), $25
               )
               ON CONFLICT ("_id") DO UPDATE SET
                 "subscriberEmail" = EXCLUDED."subscriberEmail",
                 "subscriberPhone" = EXCLUDED."subscriberPhone",
                 "slackIncomingWebhookUrl" = EXCLUDED."slackIncomingWebhookUrl",
                 "slackWorkspaceName" = EXCLUDED."slackWorkspaceName",
                 "microsoftTeamsIncomingWebhookUrl" = EXCLUDED."microsoftTeamsIncomingWebhookUrl",
                 "microsoftTeamsWorkspaceName" = EXCLUDED."microsoftTeamsWorkspaceName",
                 "subscriberWebhook" = EXCLUDED."subscriberWebhook",
                 "unsubscribeToken" = EXCLUDED."unsubscribeToken",
                 "subscriptionConfirmationToken" = EXCLUDED."subscriptionConfirmationToken",
                 "isSubscriptionConfirmed" = EXCLUDED."isSubscriptionConfirmed",
                 "isUnsubscribed" = EXCLUDED."isUnsubscribed",
                 "unsubscribedAt" = CASE
                   WHEN EXCLUDED."isUnsubscribed" THEN COALESCE(
                     EXCLUDED."unsubscribedAt",
                     "StatusPageSubscriber"."unsubscribedAt"
                   )
                   ELSE NULL
                 END,
                 "isAddedByTeam" = EXCLUDED."isAddedByTeam",
                 "sendYouHaveSubscribedMessage" = EXCLUDED."sendYouHaveSubscribedMessage",
                 "language" = EXCLUDED."language",
                 "isSubscribedToAllResources" = EXCLUDED."isSubscribedToAllResources",
                 "isSubscribedToAllEventTypes" = EXCLUDED."isSubscribedToAllEventTypes",
                 "statusPageEventTypes" = EXCLUDED."statusPageEventTypes",
                 "isSubscribedToReports" = EXCLUDED."isSubscribedToReports",
                 "updatedAt" = NOW()
               WHERE "StatusPageSubscriber"."deletedAt" IS NULL"#,
        )
        .bind(sub_uuid)
        .bind(project_uuid)
        .bind(page_uuid)
        .bind(&sub.record.subscriber_email)
        .bind(&sub.subscriber_phone)
        .bind(&enc_slack)
        .bind(&sub.slack_workspace_name)
        .bind(&enc_teams)
        .bind(&sub.microsoft_teams_workspace_name)
        .bind(&enc_webhook)
        .bind(&enc_unsub)
        .bind(&sub.subscription_confirmation_token)
        .bind(sub.record.is_confirmed)
        .bind(sub.record.is_unsubscribed)
        .bind(sub.unsubscribed_at)
        .bind(sub.is_added_by_team)
        .bind(sub.send_you_have_subscribed_message)
        .bind(&sub.language)
        .bind(creator_uuid)
        .bind(sub.is_subscribed_to_all_resources)
        .bind(sub.is_subscribed_to_all_event_types)
        .bind(event_types)
        .bind(SYSTEM_ACTOR)
        .bind(created_at)
        .bind(sub.is_subscribed_to_reports)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Never resurrect or mutate resource memberships for a concurrently soft-deleted row.
        if upsert_result.rows_affected() == 0 {
            tx.commit().await.map_err(failed)?;
            return Ok(());
        }

        write_followed_resources(&mut tx, sub_uuid, &sub.record.subscribed_resource_ids).await?;
        for job in jobs {
            job.queue_on(&mut tx).await.map_err(failed)?;
        }

        tx.commit().await.map_err(failed)?;
        if sub.record.is_confirmed && !sub.record.is_unsubscribed {
            self.milestones().reach_in_background(
                project_uuid.to_string(),
                ou_db_pg::milestones::ActivationMilestone::FirstStatusPageSubscriberAdded,
                None,
            );
        }
        Ok(())
    }

    /// Writes what `changed` holds, by the names of the columns, and nothing else of the row.
    pub(crate) async fn pg_update_subscriber(
        &self,
        sub: &StatusPageSubscriberFull,
        changed: &Map<String, Value>,
    ) -> StoreResult<()> {
        let Some(sub_uuid) = id_of(&sub.record.id) else {
            return Ok(());
        };
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let updated = sqlx::query(
            r#"UPDATE "StatusPageSubscriber" SET
                 "isSubscribedToAllResources" = COALESCE(
                   ($2::jsonb->>'isSubscribedToAllResources')::boolean,
                   "isSubscribedToAllResources"
                 ),
                 "isSubscribedToAllEventTypes" = COALESCE(
                   ($2::jsonb->>'isSubscribedToAllEventTypes')::boolean,
                   "isSubscribedToAllEventTypes"
                 ),
                 "statusPageEventTypes" = COALESCE(
                   $2::jsonb->'statusPageEventTypes', "statusPageEventTypes"
                 ),
                 "isSubscribedToReports" = COALESCE(
                   ($2::jsonb->>'isSubscribedToReports')::boolean, "isSubscribedToReports"
                 ),
                 "language" = CASE
                   WHEN $2::jsonb ? 'language' THEN $2::jsonb->>'language'
                   ELSE "language"
                 END,
                 "isUnsubscribed" = COALESCE(
                   ($2::jsonb->>'isUnsubscribed')::boolean, "isUnsubscribed"
                 ),
                 "unsubscribedAt" = CASE ($2::jsonb->>'isUnsubscribed')::boolean
                   WHEN true THEN COALESCE("unsubscribedAt", NOW())
                   WHEN false THEN NULL
                   ELSE "unsubscribedAt"
                 END,
                 "version" = "version" + 1,
                 "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(sub_uuid)
        .bind(Value::Object(changed.clone()))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if updated.rows_affected() == 1 && changed.contains_key("subscribedResourceIds") {
            let followed = &sub.record.subscribed_resource_ids;
            write_followed_resources(&mut tx, sub_uuid, followed).await?;
        }
        tx.commit().await.map_err(failed)
    }

    /// Of the openings of one link, the first to write the row confirms the subscription; the
    /// others find it confirmed (`StatusPageSubscriberService.confirmSubscription`).
    pub(crate) async fn pg_confirm_subscriber(
        &self,
        subscriber_id: &str,
        code: &str,
    ) -> StoreResult<bool> {
        let Some(sub_uuid) = id_of(subscriber_id) else {
            return Ok(false);
        };
        let confirmed: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "StatusPageSubscriber"
               SET "isSubscriptionConfirmed" = true, "version" = "version" + 1, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "subscriptionConfirmationToken" = $2
                 AND "isSubscriptionConfirmed" = false AND "isUnsubscribed" = false
                 AND "deletedAt" IS NULL
               RETURNING "projectId""#,
        )
        .bind(sub_uuid)
        .bind(code)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(project_uuid) = confirmed else {
            return Ok(false);
        };
        self.milestones().reach_in_background(
            project_uuid.to_string(),
            ou_db_pg::milestones::ActivationMilestone::FirstStatusPageSubscriberAdded,
            None,
        );
        Ok(true)
    }

    /// Without hooks, as `StatusPageSubscriberService.retireShortConfirmationCode`: nothing the
    /// team would hear of has changed.
    pub(crate) async fn pg_give_up_confirmation_code(
        &self,
        subscriber_id: &str,
        code: &str,
    ) -> StoreResult<()> {
        let Some(sub_uuid) = id_of(subscriber_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "StatusPageSubscriber"
               SET "subscriptionConfirmationToken" = NULL, "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "subscriptionConfirmationToken" = $2
                 AND "isSubscriptionConfirmed" = false AND "deletedAt" IS NULL"#,
        )
        .bind(sub_uuid)
        .bind(code)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(crate) async fn pg_soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        let Some(sub_uuid) = id_of(subscriber_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "StatusPageSubscriber"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(sub_uuid)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Exact single-statement idempotent unsubscribe matching Node's
    /// `StatusPageSubscriberService.unsubscribe()`: transitions
    /// `isUnsubscribed` from `false` to `true` atomically and returns `Some`
    /// ONLY for the caller that won the transition.
    pub(crate) async fn pg_atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        let (Some(page_uuid), Some(sub_uuid)) = (id_of(status_page_id), id_of(subscriber_id))
        else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"UPDATE "StatusPageSubscriber"
               SET "isUnsubscribed" = true,
                   "unsubscribedAt" = $1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "statusPageId" = $3
                 AND "isUnsubscribed" = false
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId", "statusPageId""#,
        )
        .bind(unsubscribed_at)
        .bind(sub_uuid)
        .bind(page_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(UnsubscribedSubscriberOutcome {
            subscriber_id: id_text(&row, "_id").map_err(failed)?,
            project_id: id_text(&row, "projectId").map_err(failed)?,
            status_page_id: id_text(&row, "statusPageId").map_err(failed)?,
        }))
    }

    pub(crate) async fn pg_get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        let Some(page_uuid) = id_of(status_page_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT sp."_id",
                      sp."projectId",
                      COALESCE(NULLIF(TRIM(sp."pageTitle"), ''), sp."name", 'Status Page') AS "pageTitle",
                      COALESCE(sp."isArchived", false) AS "isArchived",
                      COALESCE(p."isBlocked", false) AS "isProjectBlocked",
                      COALESCE(sp."showSubscriberPageOnStatusPage", true) AS "showSubscriberPageOnStatusPage",
                      COALESCE(sp."isPublicStatusPage", true) AS "isPublicStatusPage",
                      sp."logoFileId",
                      sp."smtpConfigId",
                      sp."callSmsConfigId",
                      sp."defaultLanguage",
                      COALESCE(sp."enableCustomSubscriberEmailNotificationFooterText", false) AS "enableCustomFooter",
                      sp."subscriberEmailNotificationFooterText",
                      COALESCE(sp."enableEmailSubscribers", true) AS "enableEmailSubscribers",
                      COALESCE(sp."enableSmsSubscribers", false) AS "enableSmsSubscribers",
                      COALESCE(p."enableSmsNotifications", true) AS "enableProjectSmsNotifications",
                      COALESCE(sp."enableSlackSubscribers", false) AS "enableSlackSubscribers",
                      COALESCE(sp."enableMicrosoftTeamsSubscribers", false) AS "enableMicrosoftTeamsSubscribers",
                      COALESCE(sp."enableWebhookSubscribers", false) AS "enableWebhookSubscribers",
                      COALESCE(sp."limitSubscribersToPrivateUsers", false) AS "limitSubscribersToPrivateUsers",
                      sp."sendReportsToNewSubscribers",
                      sp."allowedSubscriberEmailDomains",
                      p."planName",
                      p."paymentProviderSubscriptionStatus",
                      p."paymentProviderMeteredSubscriptionStatus",
                      (SELECT COUNT(*)::bigint
                         FROM "StatusPageSubscriber" s
                        WHERE s."projectId" = sp."projectId"
                          AND s."deletedAt" IS NULL) AS "subscriberCount"
               FROM "StatusPage" sp
               LEFT JOIN "Project" p
                 ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
               WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(page_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;

        let Some(row) = row else {
            return Ok(None);
        };
        let domains = self
            .domains_of("StatusPageDomain", "statusPageId", page_uuid)
            .await
            .map_err(failed)?;
        let allowed_raw: Option<String> = row
            .try_get("allowedSubscriberEmailDomains")
            .map_err(failed)?;
        let allowed_subscriber_email_domains =
            allowed_email_domains(allowed_raw.as_deref().unwrap_or_default());
        let plan_name: Option<String> = row.try_get("planName").map_err(failed)?;
        let sub_status: Option<String> = row
            .try_get("paymentProviderSubscriptionStatus")
            .map_err(failed)?;
        let metered_sub_status: Option<String> = row
            .try_get("paymentProviderMeteredSubscriptionStatus")
            .map_err(failed)?;
        let is_free_plan = plan_name
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case("Free"));
        // A4-T3-10 (`ProjectService.ts:6468-6475`, `SubscriptionStatus.ts:44-63`):
        // NULL / active / trialing / past_due are active; canceled / incomplete /
        // incomplete_expired / unpaid / expired / paused are inactive across both
        // regular and metered subscriptions.
        let is_subscription_unpaid = !is_subscription_status_active(sub_status.as_deref())
            || !is_subscription_status_active(metered_sub_status.as_deref());
        let id_str = id_text(&row, "_id").map_err(failed)?;
        let logo_file_id: Option<Uuid> = row.try_get("logoFileId").map_err(failed)?;
        let logo_url = logo_file_id.map(|_| format!("/status-page-api/logo/{id_str}"));
        let smtp_config_id = row
            .try_get::<Option<Uuid>, _>("smtpConfigId")
            .map_err(failed)?
            .map(|u| u.to_string());
        let call_sms_config_id = row
            .try_get::<Option<Uuid>, _>("callSmsConfigId")
            .map_err(failed)?
            .map(|u| u.to_string());
        let enable_custom_footer: bool = row.try_get("enableCustomFooter").map_err(failed)?;
        let custom_footer_text = if enable_custom_footer {
            row.try_get::<Option<String>, _>("subscriberEmailNotificationFooterText")
                .map_err(failed)?
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let subscriber_count: i64 = row.try_get("subscriberCount").map_err(failed)?;

        Ok(Some(StatusPageSubscriberPolicy {
            status_page_id: id_str,
            project_id: id_text(&row, "projectId").map_err(failed)?,
            page_title: row.try_get("pageTitle").map_err(failed)?,
            domains,
            is_archived: row.try_get("isArchived").map_err(failed)?,
            is_project_blocked: row.try_get("isProjectBlocked").map_err(failed)?,
            show_subscriber_page_on_status_page: row
                .try_get("showSubscriberPageOnStatusPage")
                .map_err(failed)?,
            is_public_status_page: row.try_get("isPublicStatusPage").map_err(failed)?,
            logo_url,
            smtp_config_id,
            call_sms_config_id,
            custom_footer_text,
            default_language: row
                .try_get::<Option<String>, _>("defaultLanguage")
                .map_err(failed)?
                .map(|language| language.trim().to_string())
                .filter(|language| !language.is_empty()),
            enable_email_subscribers: row.try_get("enableEmailSubscribers").map_err(failed)?,
            enable_sms_subscribers: row.try_get("enableSmsSubscribers").map_err(failed)?,
            enable_project_sms_notifications: row
                .try_get("enableProjectSmsNotifications")
                .map_err(failed)?,
            enable_slack_subscribers: row.try_get("enableSlackSubscribers").map_err(failed)?,
            enable_microsoft_teams_subscribers: row
                .try_get("enableMicrosoftTeamsSubscribers")
                .map_err(failed)?,
            enable_webhook_subscribers: row.try_get("enableWebhookSubscribers").map_err(failed)?,
            send_reports_to_new_subscribers: row
                .try_get("sendReportsToNewSubscribers")
                .map_err(failed)?,
            limit_subscribers_to_private_users: row
                .try_get("limitSubscribersToPrivateUsers")
                .map_err(failed)?,
            allowed_subscriber_email_domains,
            is_free_plan,
            is_subscription_unpaid,
            project_subscriber_count: u64::try_from(subscriber_count).unwrap_or(0),
        }))
    }

    /// The page's own template of a subscriber message, for `event_type` on `method`
    /// (`getTemplateForStatusPage`): the newest the page is linked to, with a body.
    pub(crate) async fn pg_get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        let Some(page_uuid) = id_of(status_page_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            // Only links the page's own project made, to its own templates.
            r#"SELECT t."emailSubject", t."templateBody"
               FROM "StatusPageSubscriberNotificationTemplateStatusPage" j
               JOIN "StatusPage" sp
                 ON sp."_id" = j."statusPageId"
                AND sp."projectId" = j."projectId"
               JOIN "StatusPageSubscriberNotificationTemplate" t
                 ON t."_id" = j."statusPageSubscriberNotificationTemplateId"
                AND t."projectId" = j."projectId"
                AND t."deletedAt" IS NULL
               WHERE j."statusPageId" = $1
                 AND j."deletedAt" IS NULL
                 AND t."eventType" = $2
                 AND t."notificationMethod" = $3
               ORDER BY t."createdAt" DESC
               LIMIT 1"#,
        )
        .bind(page_uuid)
        .bind(event_type)
        .bind(method)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let body: Option<String> = row.try_get("templateBody").map_err(failed)?;
        let subject: Option<String> = row.try_get("emailSubject").map_err(failed)?;
        Ok(body
            .filter(|body| !body.trim().is_empty())
            .map(|template_body| SubscriberMessageTemplate {
                email_subject: subject.filter(|subject| !subject.trim().is_empty()),
                template_body,
            }))
    }

    pub(crate) async fn pg_signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        let (Some(page_uuid), Some(session_uuid), Some(user_uuid)) = (
            id_of(status_page_id),
            id_of(session_id),
            id_of(private_user_id),
        ) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT s."additionalInfo", u."email"
               FROM "StatusPagePrivateUserSession" s
               INNER JOIN "StatusPage" sp
                 ON sp."_id" = s."statusPageId"
                 AND sp."deletedAt" IS NULL
               INNER JOIN "StatusPagePrivateUser" u
                 ON u."_id" = s."statusPagePrivateUserId"
               LEFT JOIN "StatusPageSSO" sso
                 ON sso."_id" = s."statusPageSsoId"
               LEFT JOIN "StatusPageOIDC" oidc
                 ON oidc."_id" = s."statusPageOidcId"
               WHERE s."_id" = $1
                 AND s."statusPageId" = $2
                 AND s."statusPagePrivateUserId" = $3
                 AND s."deletedAt" IS NULL
                 AND u."statusPageId" = $2
                 AND u."deletedAt" IS NULL
                 AND s."isRevoked" = false
                 AND s."refreshTokenExpiresAt" > NOW()
                 AND (
                   (
                     s."statusPageSsoId" IS NOT NULL
                     AND sso."_id" = s."statusPageSsoId"
                     AND sso."statusPageId" = s."statusPageId"
                     AND sso."isEnabled" = true
                     AND sso."deletedAt" IS NULL
                     AND (sso."signInsEndedAt" IS NULL OR sso."signInsEndedAt" < s."createdAt")
                   )
                   OR (
                     s."statusPageOidcId" IS NOT NULL
                     AND oidc."_id" = s."statusPageOidcId"
                     AND oidc."statusPageId" = s."statusPageId"
                     AND oidc."isEnabled" = true
                     AND oidc."deletedAt" IS NULL
                     AND (oidc."signInsEndedAt" IS NULL OR oidc."signInsEndedAt" < s."createdAt")
                   )
                   OR (
                     COALESCE(sp."requireSsoForLogin", false) = false
                     AND s."statusPageSsoId" IS NULL
                     AND s."statusPageOidcId" IS NULL
                   )
                 )
                 AND (
                   sp."privateUserSessionLengthInHours" IS NULL
                   -- A value outside what can be written, 1 hour to a year, is no limit.
                   OR sp."privateUserSessionLengthInHours" NOT BETWEEN 1 AND 8760
                   OR s."createdAt" > NOW() - make_interval(hours => sp."privateUserSessionLengthInHours"::integer)
                 )
               LIMIT 1"#,
        )
        .bind(session_uuid)
        .bind(page_uuid)
        .bind(user_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;

        let Some(row) = row else {
            return Ok(None);
        };
        let additional_info: Option<Value> = row.try_get("additionalInfo").map_err(failed)?;
        let is_login_code = additional_info
            .as_ref()
            .and_then(|v| v.get("oneuptimeStatusPageSessionPurpose"))
            .and_then(Value::as_str)
            == Some("login-code");
        if is_login_code {
            return Ok(None);
        }
        let email: Option<String> = row.try_get("email").map_err(failed)?;
        Ok(Some(email.unwrap_or_default().trim().to_string()))
    }

    pub(crate) async fn pg_resources_shown_to_visitors(
        &self,
        status_page_id: &str,
        resource_ids: &[String],
    ) -> StoreResult<HashSet<String>> {
        let asked: Vec<Uuid> = resource_ids.iter().filter_map(|id| id_of(id)).collect();
        let Some(page) = id_of(status_page_id).filter(|_| !asked.is_empty()) else {
            return Ok(HashSet::new());
        };
        let shown: Vec<String> = sqlx::query_scalar(
            r#"SELECT r."_id"::text
               FROM "StatusPageResource" r
               LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
               WHERE r."statusPageId" = $1
                 AND r."_id" = ANY($2)
                 AND r."deletedAt" IS NULL
                 AND COALESCE(m."isArchived", false) = false"#,
        )
        .bind(page)
        .bind(asked)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        Ok(HashSet::from_iter(shown))
    }

    pub(crate) async fn pg_find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        let Some(page_uuid) = id_of(status_page_id) else {
            return Ok(Vec::new());
        };
        let creator_uuid = creator_user_id.and_then(id_of);
        let rows: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id"::text AS "userId", lower(TRIM(u."email")) AS "email"
               FROM "StatusPage" sp
               JOIN "TeamMember" pm
                 ON pm."projectId" = sp."projectId"
                AND pm."deletedAt" IS NULL
                AND COALESCE(pm."hasAcceptedInvitation", true) = true
               JOIN "User" u
                 ON u."_id" = pm."userId"
                AND u."deletedAt" IS NULL
                AND u."email" IS NOT NULL
                AND TRIM(u."email") <> ''
               WHERE sp."_id" = $1
                 AND sp."deletedAt" IS NULL
                 AND (
                     u."_id" = $2
                     OR EXISTS (
                         SELECT 1 FROM "StatusPageOwnerUser" ou
                         WHERE ou."statusPageId" = sp."_id"
                           AND ou."userId" = u."_id"
                           AND ou."deletedAt" IS NULL
                     )
                     OR EXISTS (
                         SELECT 1 FROM "StatusPageOwnerTeam" ot
                         JOIN "TeamMember" tm
                           ON tm."teamId" = ot."teamId"
                          AND tm."userId" = u."_id"
                          AND tm."deletedAt" IS NULL
                          AND COALESCE(tm."hasAcceptedInvitation", true) = true
                         WHERE ot."statusPageId" = sp."_id"
                           AND ot."deletedAt" IS NULL
                     )
                 )
               ORDER BY "email" ASC, "userId" ASC"#,
        )
        .bind(page_uuid)
        .bind(creator_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|(user_id, email)| NoticeRecipient { user_id, email })
            .collect())
    }

    pub(crate) async fn pg_find_user_name_or_email(
        &self,
        user_id: &str,
    ) -> StoreResult<Option<String>> {
        let Some(user_uuid) = id_of(user_id) else {
            return Ok(None);
        };
        let found: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT u."name", u."email" FROM "User" u
               WHERE u."_id" = $1 AND u."deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        // `creator.name || creator.email`, as JavaScript's `||` reads them.
        Ok(found.and_then(|(name, email)| {
            name.filter(|name| !name.is_empty())
                .or(email.filter(|email| !email.is_empty()))
        }))
    }

    pub(crate) async fn pg_find_status_page_name(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<String>> {
        let Some(page_uuid) = id_of(status_page_id) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT COALESCE(NULLIF(sp."name", ''), NULLIF(sp."pageTitle", ''), 'Status Page')
               FROM "StatusPage" sp
               WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL"#,
        )
        .bind(page_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)
    }
}
