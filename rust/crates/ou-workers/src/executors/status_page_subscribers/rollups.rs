//! Owner email burst rollup template formatting and batch flushing (`EmailRollup:FlushDueRollups`).

use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::rollup_category::{
    rollup_category_for_event, rollup_category_label, rollup_category_rank,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

pub(super) fn escape_rollup_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Builds the exact template variables consumed by `NotificationRollup.hbs`.
pub fn build_email_rollup_template_vars(
    project_id: Uuid,
    project_name: &str,
    dashboard_base_url: &str,
    total_count: usize,
    items: &[(String, String, Option<String>)],
) -> Map<String, Value> {
    let base = dashboard_base_url.trim_end_matches('/');
    let project_home_link = format!("{base}/dashboard/{project_id}");
    let preferences_link =
        format!("{base}/dashboard/{project_id}/user-settings/notification-settings");
    let escaped_project = escape_rollup_html(project_name);
    let noun = if total_count == 1 {
        "notification"
    } else {
        "notifications"
    };
    let rollup_title = format!("{total_count} {noun} in {project_name}");
    let rollup_intro_html = format!(
        "Here is a summary of recent notifications for <strong>{escaped_project}</strong>."
    );
    let summary_count = format!("{total_count} {noun}");
    let summary_window = format!("Last {EMAIL_ROLLUP_FLUSH_AFTER_MINUTES} minutes");

    // Each item in the category Node filed its event type in
    // (`ROLLUP_CATEGORY_BY_EVENT_TYPE`), each section in Node's order and under
    // its heading (`ROLLUP_CATEGORY_ORDER`, `ROLLUP_CATEGORY_LABEL`).
    let mut category_order: Vec<&'static str> = Vec::new();
    let mut category_totals: std::collections::HashMap<&'static str, usize> =
        std::collections::HashMap::new();
    for (ev, _, _) in items {
        let cat = rollup_category_for_event(ev);
        if !category_totals.contains_key(cat) {
            category_order.push(cat);
        }
        *category_totals.entry(cat).or_insert(0) += 1;
    }
    category_order.sort_by_key(|cat| rollup_category_rank(cat));

    // The counts line: the most first, then by heading (`buildRollupEmail`).
    let mut counted: Vec<(usize, &'static str)> = category_order
        .iter()
        .map(|cat| {
            (
                category_totals.get(cat).copied().unwrap_or(0),
                rollup_category_label(cat),
            )
        })
        .collect();
    counted.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let category_counts = counted
        .iter()
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" \u{00b7} ");

    let rendered_slice = &items[..items.len().min(EMAIL_ROLLUP_MAX_ROWS_RENDERED)];
    let mut rows: Vec<Value> = Vec::with_capacity(rendered_slice.len());
    for cat in &category_order {
        let cat_count = category_totals.get(cat).copied().unwrap_or(0);
        let mut first_in_section = true;
        for (ev, subj, link_opt) in rendered_slice {
            if rollup_category_for_event(ev) != *cat {
                continue;
            }
            let link = link_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("");
            let has_link = !link.is_empty();
            rows.push(json!({
                "isSectionStart": if first_in_section { "true" } else { "false" },
                "sectionLabel": rollup_category_label(cat),
                "sectionCount": format!("{cat_count}"),
                "rowBackground": "#ffffff",
                "hasLink": if has_link { "true" } else { "false" },
                "link": link,
                "title": subj,
                "hasDetails": "false",
                "hasSeverity": "false",
                "hasSeverityColor": "false",
                "hasCurrentState": "false",
                "hasCurrentStateColor": "false",
                "metaLabel": ev,
            }));
            first_in_section = false;
        }
    }

    let omitted = total_count.saturating_sub(rows.len());
    let has_more = omitted > 0;
    let more_text_html = if has_more {
        format!(
            "And <strong>{omitted}</strong> more {} in <strong>{escaped_project}</strong>.",
            if omitted == 1 {
                "notification"
            } else {
                "notifications"
            }
        )
    } else {
        String::new()
    };

    let mut vars = Map::new();
    vars.insert("projectName".to_string(), json!(project_name));
    vars.insert("rollupTitle".to_string(), json!(rollup_title));
    vars.insert("rollupIntroHtml".to_string(), json!(rollup_intro_html));
    vars.insert("summaryCount".to_string(), json!(summary_count));
    vars.insert("summaryWindow".to_string(), json!(summary_window));
    vars.insert("categoryCounts".to_string(), json!(category_counts));
    vars.insert("rows".to_string(), Value::Array(rows));
    vars.insert(
        "hasMore".to_string(),
        json!(if has_more { "true" } else { "false" }),
    );
    vars.insert("moreTextHtml".to_string(), json!(more_text_html));
    vars.insert("projectHomeLink".to_string(), json!(project_home_link));
    vars.insert(
        "preferencesHtml".to_string(),
        json!("You received this digest because owner email notifications are enabled for your account in this project."),
    );
    vars.insert("preferencesLink".to_string(), json!(preferences_link));
    vars
}

/// Job #19: `EmailRollup:FlushDueRollups` (owner-email burst rollup using
/// `NotificationRollup.hbs`).
pub async fn flush_due_email_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(EMAIL_ROLLUP_FLUSH_AFTER_MINUTES);
    let epoch_secs =
        (now.timestamp() / (EMAIL_ROLLUP_EPOCH_MINUTES * 60)) * (EMAIL_ROLLUP_EPOCH_MINUTES * 60);
    let claim_epoch = DateTime::from_timestamp(epoch_secs, 0).unwrap_or(now);
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0u64;

    // 1. Flush any due unbatched `UserNotificationEmailRollupItem` buckets.
    let buckets: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "projectId", "userId", "toEmail"
           FROM "UserNotificationEmailRollupItem"
           WHERE "deletedAt" IS NULL
             AND "sentAt" IS NULL
             AND "createdAt" <= $1
           LIMIT $2"#,
    )
    .bind(cutoff)
    .bind(i64::try_from(EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK).unwrap_or(50))
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (project_id, user_id, to_email) in buckets {
        if deadline.has_passed() {
            break;
        }
        let batch_id = Uuid::new_v4();
        let inserted = sqlx::query(
            r#"INSERT INTO "UserNotificationEmailRollupBatch" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "toEmail",
                   "claimEpochStartsAt", "claimedAt", "itemCount",
                   "status", "statusMessage"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $2, 0, 'Claimed', 'Claimed for flush.')
               ON CONFLICT DO NOTHING"#,
        )
        .bind(batch_id)
        .bind(now)
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .bind(claim_epoch)
        .execute(&deps.pool)
        .await;
        let Ok(ins) = inserted else {
            continue;
        };
        if ins.rows_affected() == 0 {
            continue;
        }

        // Claim up to 500 oldest items FIFO.
        let stamped: Vec<(Uuid, String, String, Option<String>)> = sqlx::query_as(
            r#"WITH picked AS (
                   SELECT "_id" FROM "UserNotificationEmailRollupItem"
                   WHERE "deletedAt" IS NULL
                     AND "sentAt" IS NULL
                     AND "projectId" = $1
                     AND "userId" = $2
                     AND "toEmail" = $3
                   ORDER BY "createdAt" ASC, "_id" ASC
                   LIMIT $4
               )
               UPDATE "UserNotificationEmailRollupItem" i
               SET "sentAt" = $5, "rollupBatchId" = $6, "updatedAt" = $5
               FROM picked
               WHERE i."_id" = picked."_id" AND i."sentAt" IS NULL
               RETURNING i."_id", i."eventType", i."subject", i."viewLink""#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .bind(EMAIL_ROLLUP_MAX_ITEMS_PER_BATCH)
        .bind(now)
        .bind(batch_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        if stamped.is_empty() {
            let _ =
                finalize_rollup_batch(&deps.pool, batch_id, "Empty", 0, "No pending items.").await;
            continue;
        }

        // Re-verify membership, verified email, and enabled event types.
        let is_member: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);

        let email_verified: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserEmail"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND LOWER("email") = LOWER($3)
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);

        if !is_member || !email_verified {
            let _ = finalize_rollup_batch(
                &deps.pool,
                batch_id,
                "Skipped",
                i32::try_from(stamped.len()).unwrap_or(0),
                "User is no longer a project member or email is unverified.",
            )
            .await;
            processed = processed.saturating_add(1);
            continue;
        }

        let enabled_events: HashSet<String> = sqlx::query_scalar::<_, String>(
            r#"SELECT "eventType" FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "alertByEmail" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();

        let filtered: Vec<&(Uuid, String, String, Option<String>)> = stamped
            .iter()
            .filter(|(_, ev, _, _)| enabled_events.is_empty() || enabled_events.contains(ev))
            .collect();

        if filtered.is_empty() {
            let _ = finalize_rollup_batch(
                &deps.pool,
                batch_id,
                "Skipped",
                0,
                "All rolled-up notification types were disabled by user.",
            )
            .await;
            processed = processed.saturating_add(1);
            continue;
        }

        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());

        let count = filtered.len();
        let rollup_items: Vec<(String, String, Option<String>)> = filtered
            .iter()
            .map(|(_, ev, subj, link)| (ev.clone(), subj.clone(), link.clone()))
            .collect();
        let subject = format!("[{project_name}] {count} notifications rolled up");
        let vars = build_email_rollup_template_vars(
            project_id,
            &project_name,
            &deps.public_base_url(),
            count,
            &rollup_items,
        );

        let envelope = EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("NotificationRollup.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher
            .send_email(&to_email, envelope, &about, None)
            .await;
        let (st, msg) = if out.sent {
            ("Sent", "Rollup digest email sent.")
        } else {
            ("Failed", out.status_message.as_str())
        };
        let _ = finalize_rollup_batch(
            &deps.pool,
            batch_id,
            st,
            i32::try_from(count).unwrap_or(0),
            msg,
        )
        .await;
        processed = processed.saturating_add(1);
    }

    // 2. Also settle any pre-existing `'Pending'` rollup batches (legacy/test rows).
    let pending_batches: Vec<(Uuid, Uuid, Uuid, String, i32)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "userId", "toEmail", COALESCE("itemCount", 0)
           FROM "UserNotificationEmailRollupBatch"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Pending'
             AND "claimEpochStartsAt" <= $1
           ORDER BY "claimEpochStartsAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (batch_id, project_id, user_id, to_email, item_count) in pending_batches {
        if deadline.has_passed() {
            break;
        }
        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
        let vars = build_email_rollup_template_vars(
            project_id,
            &project_name,
            &deps.public_base_url(),
            usize::try_from(item_count.max(0)).unwrap_or(0),
            &[],
        );
        let envelope = EmailEnvelope {
            subject: format!("{item_count} notifications rolled up"),
            is_subject_literal: true,
            template_type: Some("NotificationRollup.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher
            .send_email(&to_email, envelope, &about, None)
            .await;
        let (st, msg) = if out.sent {
            ("Sent", "Rollup batch flushed.")
        } else {
            ("Failed", out.status_message.as_str())
        };
        let _ = finalize_rollup_batch(&deps.pool, batch_id, st, item_count, msg).await;
        processed = processed.saturating_add(1);
    }

    Ok(processed)
}

async fn finalize_rollup_batch(
    pool: &PgPool,
    batch_id: Uuid,
    status: &str,
    item_count: i32,
    message: &str,
) -> Result<(), sqlx::Error> {
    let clipped: String = message.chars().take(500).collect();
    sqlx::query(
        r#"UPDATE "UserNotificationEmailRollupBatch"
           SET "status" = $2,
               "itemCount" = $3,
               "statusMessage" = $4,
               "sentAt" = CASE WHEN $2 = 'Sent' THEN NOW() ELSE "sentAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(batch_id)
    .bind(status)
    .bind(item_count)
    .bind(&clipped)
    .execute(pool)
    .await?;
    Ok(())
}
