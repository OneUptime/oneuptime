//! Subscriber batching, localized template rendering, per-channel notification delivery, and feed logging.

use super::*;
use crate::execution::JobDeadline;
use crate::executors::incident_custom_fields::{dates_in_html, dates_on_page};
use crate::executors::support::ExecutorDeps;
use crate::node_dates::friendly_server_date;
use crate::user_notifications::{resolve_url_ips, ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch, DeliveryProvider,
};
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_i18n::ServerTranslator;
use ou_markdown::email::render_email_markdown;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::custom_channel::allows_private_network_webhooks;
use ou_notifications::email_settings::EmailServer;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::slack::{is_valid_slack_incoming_webhook_url, SlackClient};
use ou_notifications::teams::{
    is_valid_teams_incoming_webhook_url, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

#[derive(Debug, Default)]
pub(super) struct DeliveryReport {
    pub(super) pages_attempted: u64,
    pub(super) total_sent: u64,
    pub(super) total_failed: u64,
    pub(super) unreached: u64,
}

/// Decrypts an encrypted `StatusPageSubscriber` column (`subscriberWebhook`,
/// `slackIncomingWebhookUrl`, `microsoftTeamsIncomingWebhookUrl`, or
/// `unsubscribeToken`), handling Rust `enc:v1:` ciphertext, legacy Node
/// ciphertext (with key rotation), and legacy plaintext values (`#14445`).
pub(super) fn decrypt_subscriber_secret(
    raw: Option<String>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    is_plain: impl Fn(&str) -> bool,
) -> Option<String> {
    let trimmed = raw?.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && is_plain(&trimmed) {
        return Some(trimmed);
    }
    let effective_secret = if encryption_secret.is_empty() {
        "secret"
    } else {
        encryption_secret
    };
    match decrypt_with_rotation(&trimmed, effective_secret, previous_encryption_secret) {
        Ok(plain) => {
            let plain_trimmed = plain.trim().to_string();
            (!plain_trimmed.is_empty()).then_some(plain_trimmed)
        }
        Err(_) if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) => Some(trimmed),
        Err(_) => None,
    }
}

pub(super) fn is_plaintext_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

pub(super) async fn query_subscribers_batch(
    deps: &ExecutorDeps,
    page: &LoadedStatusPage,
    after_id: Option<Uuid>,
) -> Result<SubscriberBatch, sqlx::Error> {
    let pool = &deps.pool;
    let encryption_secret = deps.env.encryption_secret_or_default();
    let previous_encryption_secret = deps.env.previous_encryption_secret();
    let private_clause = if page.limit_to_private_users {
        r#"AND "subscriberEmail" IS NOT NULL AND TRIM("subscriberEmail") <> ''
           AND LOWER(TRIM("subscriberEmail")) IN (
               SELECT LOWER(TRIM("email")) FROM "StatusPagePrivateUser"
               WHERE "statusPageId" = $1 AND "deletedAt" IS NULL AND "email" IS NOT NULL
           )"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT "_id", "subscriberEmail", "subscriberPhone", "subscriberWebhook",
                  "slackIncomingWebhookUrl", "microsoftTeamsIncomingWebhookUrl",
                  COALESCE("isSubscribedToAllResources", TRUE) AS "allRes",
                  COALESCE("isSubscribedToAllEventTypes", TRUE) AS "allEv",
                  COALESCE("isSubscribedToAllIncidentCategories", TRUE) AS "allCategories",
                  ARRAY(SELECT c."statusPageIncidentCategoryId" FROM "StatusPageSubscriberStatusPageIncidentCategory" c WHERE c."statusPageSubscriberId" = "StatusPageSubscriber"."_id") AS "categoryIds",
                  "statusPageEventTypes", "unsubscribeToken",
                  COALESCE("isAddedByTeam", FALSE) AS "addedByTeam",
                  "language"
           FROM "StatusPageSubscriber"
           WHERE "statusPageId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isUnsubscribed", FALSE) = FALSE
             AND COALESCE("isSubscriptionConfirmed", TRUE) = TRUE
             AND ($2::uuid IS NULL OR "_id" > $2)
             {private_clause}
           ORDER BY "_id" ASC
           LIMIT $3"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(page.id)
        .bind(after_id)
        .bind(SUBSCRIBER_BATCH_SIZE)
        .fetch_all(pool)
        .await?;

    let rows_fetched = rows.len();
    let mut last_id: Option<Uuid> = None;
    let mut out = Vec::with_capacity(rows_fetched);
    for row in rows {
        let Ok(sub_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        last_id = Some(sub_id);
        let email: Option<String> = row
            .try_get::<Option<String>, _>("subscriberEmail")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(ref em) = email {
            if !email_matches_allowed_domains(em, &page.allowed_email_domains) {
                continue;
            }
        }

        let raw_token: Option<String> = row.try_get("unsubscribeToken").ok().flatten();
        let decrypted_token = decrypt_subscriber_secret(
            raw_token,
            &encryption_secret,
            previous_encryption_secret.as_deref(),
            is_valid_hex64,
        );
        let token = match decrypted_token.as_deref() {
            Some(t) if is_valid_hex64(t) => t.to_string(),
            _ => {
                let minted = mint_unsubscribe_token();
                let stored = if encryption_secret.is_empty() {
                    minted.clone()
                } else {
                    encrypt(&minted, &encryption_secret)
                };
                let _ = sqlx::query(
                    r#"UPDATE "StatusPageSubscriber"
                       SET "unsubscribeToken" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sub_id)
                .bind(&stored)
                .execute(pool)
                .await;
                minted
            }
        };

        let event_types: Vec<String> = row
            .try_get::<Option<Value>, _>("statusPageEventTypes")
            .ok()
            .flatten()
            .and_then(|v| v.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let (phone, webhook, slack_webhook, teams_webhook) = if page.limit_to_private_users {
            (None, None, None, None)
        } else {
            let clean = |col: &str| {
                row.try_get::<Option<String>, _>(col)
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let clean_secret_url = |col: &str| {
                decrypt_subscriber_secret(
                    row.try_get::<Option<String>, _>(col).ok().flatten(),
                    &encryption_secret,
                    previous_encryption_secret.as_deref(),
                    is_plaintext_url,
                )
            };
            (
                clean("subscriberPhone"),
                clean_secret_url("subscriberWebhook"),
                clean_secret_url("slackIncomingWebhookUrl"),
                clean_secret_url("microsoftTeamsIncomingWebhookUrl"),
            )
        };

        out.push(LoadedSubscriber {
            id: sub_id,
            email,
            phone,
            webhook,
            slack_webhook,
            teams_webhook,
            is_subscribed_to_all_resources: row.try_get("allRes").unwrap_or(true),
            is_subscribed_to_all_event_types: row.try_get("allEv").unwrap_or(true),
            all_categories: row.try_get("allCategories")?,
            category_ids: row
                .try_get::<Vec<Uuid>, _>("categoryIds")?
                .into_iter()
                .collect(),
            event_types,
            unsubscribe_token: token,
            is_added_by_team: row.try_get("addedByTeam").unwrap_or(false),
            language: row
                .try_get::<Option<String>, _>("language")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        });
    }
    Ok(SubscriberBatch {
        subscribers: out,
        rows_fetched,
        last_id,
    })
}

pub(super) async fn load_subscriber_resource_ids(
    pool: &PgPool,
    page_id: Uuid,
    subscriber_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, sqlx::Error> {
    if subscriber_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT j."statusPageSubscriberId", j."statusPageResourceId"
           FROM "StatusPageSubscriberStatusPageResource" j
           JOIN "StatusPageResource" r
             ON r."_id" = j."statusPageResourceId"
            AND r."statusPageId" = $1
            AND r."deletedAt" IS NULL
           WHERE j."statusPageSubscriberId" = ANY($2::uuid[])"#,
    )
    .bind(page_id)
    .bind(subscriber_ids)
    .fetch_all(pool)
    .await?;

    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (sub_id, res_id) in rows {
        map.entry(sub_id).or_default().insert(res_id);
    }
    Ok(map)
}

#[derive(Debug, Clone)]
pub(super) struct CustomTemplateRow {
    pub(super) email_subject: Option<String>,
    pub(super) template_body: String,
}

pub(super) async fn load_custom_template(
    pool: &PgPool,
    project_id: Uuid,
    page_id: Uuid,
    event_type: &str,
    method: &str,
) -> Option<CustomTemplateRow> {
    let (subj, body_opt): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT t."emailSubject", t."templateBody"
           FROM "StatusPageSubscriberNotificationTemplateStatusPage" j
           JOIN "StatusPageSubscriberNotificationTemplate" t
             ON t."_id" = j."statusPageSubscriberNotificationTemplateId"
            AND t."projectId" = $1
            AND t."deletedAt" IS NULL
           WHERE j."statusPageId" = $2
             AND j."projectId" = $1
             AND j."deletedAt" IS NULL
             AND t."eventType" = $3
             AND t."notificationMethod" = $4
           ORDER BY t."createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(page_id)
    .bind(event_type)
    .bind(method)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let body = body_opt.filter(|s| !s.trim().is_empty())?;
    Some(CustomTemplateRow {
        email_subject: subj.filter(|s| !s.trim().is_empty()),
        template_body: body,
    })
}

/// Builds BOTH the email-HTML variable map (used by default `.hbs` templates and
/// custom email HTML bodies) AND the plain-text variable map (used by email subjects,
/// SMS, Slack, and Microsoft Teams custom templates) from one unified `EventNotificationPayload`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_event_template_vars(
    kind: SubscriberNotificationJobKind,
    page: &LoadedStatusPage,
    payload: &EventNotificationPayload,
    resources_names: &[String],
    affected_status_pages: &str,
    details_url: &str,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
) -> (Map<String, Value>, Map<String, Value>) {
    let none_label = translator.translate_text("None");
    let resources_plain = if resources_names.is_empty() {
        none_label.clone()
    } else {
        resources_names.join(", ")
    };
    let resources_html = if resources_names.is_empty() {
        safe_html_escape(&none_label)
    } else {
        resources_names
            .iter()
            .map(|n| safe_html_escape(n))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let desc_html = if payload.description_markdown.trim().is_empty() {
        String::new()
    } else {
        render_email_markdown(&payload.description_markdown)
    };
    let note_plain = payload.note_markdown.as_deref().unwrap_or("").to_string();
    let note_html = if note_plain.trim().is_empty() {
        String::new()
    } else {
        render_email_markdown(&note_plain)
    };
    let postmortem_plain = payload
        .postmortem_markdown
        .as_deref()
        .unwrap_or("")
        .to_string();
    let postmortem_html = if postmortem_plain.trim().is_empty() {
        String::new()
    } else {
        render_email_markdown(&postmortem_plain)
    };

    // When it was posted, starts and ends, on the server's clock; and its start in each of the
    // page's time zones (`SubscriberTemplateValues.date`, `scheduledAt`).
    let language = translator.language();
    let date = |at: Option<DateTime<Utc>>| {
        at.map(|at| friendly_server_date(at, language))
            .unwrap_or_default()
    };
    let posted_at = date(payload.posted_at);
    let scheduled_start = date(payload.starts_at);
    let scheduled_end = date(payload.ends_at);
    let scheduled_at = payload
        .starts_at
        .map(|at| dates_on_page(at, &page.subscriber_timezones, language))
        .unwrap_or_default();

    let state_label = payload.state_name.as_deref().unwrap_or("").to_string();
    let state_color = payload.state_color.as_deref().unwrap_or("").to_string();
    let state_text_color = if state_color.is_empty() {
        String::new()
    } else {
        contrast_text_color(&state_color).to_string()
    };

    let sev_label = payload.severity_name.as_deref().unwrap_or("").to_string();
    let sev_color = payload.severity_color.as_deref().unwrap_or("").to_string();
    let sev_text_color = if sev_color.is_empty() {
        String::new()
    } else {
        contrast_text_color(&sev_color).to_string()
    };

    let labels_joined = payload.incident_labels.join(", ");

    let email_title = match kind {
        SubscriberNotificationJobKind::IncidentStateChanged
        | SubscriberNotificationJobKind::EpisodeStateChanged => {
            let effective_state = if state_label.is_empty() {
                translator.translate_text("Updated")
            } else {
                state_label.clone()
            };
            if resources_names.is_empty() {
                translator
                    .translate_template("Incident is {{state}}", &[("state", &effective_state)])
            } else {
                translator.translate_template(
                    "Incident on {{resources}} is {{state}}",
                    &[("resources", &resources_plain), ("state", &effective_state)],
                )
            }
        }
        _ => payload.title.clone(),
    };

    let mut email_vars = Map::new();
    let mut plain_vars = Map::new();

    // Shared status page variables
    for (k, v) in [
        ("statusPageName", page.name.as_str()),
        ("statusPageUrl", page.url.as_str()),
        ("detailsUrl", details_url),
        ("unsubscribeUrl", unsubscribe_url),
        ("logoUrl", page.logo_url.as_str()),
        (
            "isPublicStatusPage",
            if page.is_public { "true" } else { "false" },
        ),
        (
            "subscriberEmailNotificationFooterText",
            page.footer_text.as_str(),
        ),
        ("preheader", payload.title.as_str()),
        ("emailTitle", email_title.as_str()),
        ("affectedStatusPages", affected_status_pages),
        ("incidentLabels", labels_joined.as_str()),
    ] {
        email_vars.insert(k.to_string(), json!(v));
        plain_vars.insert(k.to_string(), json!(v));
    }

    email_vars.insert("resourcesAffected".to_string(), json!(resources_html));
    plain_vars.insert("resourcesAffected".to_string(), json!(resources_plain));

    // Note & postedAt (populated on note events + kept under postedNote alias)
    email_vars.insert("note".to_string(), json!(note_html));
    email_vars.insert("postedNote".to_string(), json!(note_html));
    email_vars.insert("postedAt".to_string(), json!(posted_at));
    plain_vars.insert("note".to_string(), json!(note_plain));
    plain_vars.insert("postedNote".to_string(), json!(note_plain));
    plain_vars.insert("postedAt".to_string(), json!(posted_at));

    // Incident fields
    if payload.incident_id.is_some() {
        for (k, v) in [
            ("incidentTitle", payload.title.as_str()),
            ("incidentNumber", payload.incident_number.as_str()),
            ("incidentState", state_label.as_str()),
            ("incidentStateColor", state_color.as_str()),
            ("incidentStateTextColor", state_text_color.as_str()),
            ("incidentSeverity", sev_label.as_str()),
            ("incidentSeverityColor", sev_color.as_str()),
            ("incidentSeverityTextColor", sev_text_color.as_str()),
        ] {
            if !v.is_empty()
                || matches!(
                    k,
                    "incidentTitle" | "incidentNumber" | "incidentState" | "incidentSeverity"
                )
            {
                email_vars.insert(k.to_string(), json!(v));
                plain_vars.insert(k.to_string(), json!(v));
            }
        }
        email_vars.insert("incidentDescription".to_string(), json!(desc_html));
        plain_vars.insert(
            "incidentDescription".to_string(),
            json!(payload.description_markdown),
        );
        email_vars.insert("postmortemNote".to_string(), json!(postmortem_html));
        email_vars.insert("incidentPostmortem".to_string(), json!(postmortem_html));
        plain_vars.insert("postmortemNote".to_string(), json!(postmortem_plain));
        plain_vars.insert("incidentPostmortem".to_string(), json!(postmortem_plain));

        let custom_fields = &payload.incident_custom_fields;
        let rows = custom_fields.email_rows(&page.subscriber_timezones);
        if !rows.is_empty() {
            email_vars.insert("customFieldRows".to_string(), Value::Array(rows));
        }
        let values = custom_fields.template_values(&page.subscriber_timezones, translator);
        for (vars, by_key) in [
            (&mut email_vars, values.html_by_key),
            (&mut plain_vars, values.plain_by_key),
        ] {
            let by_key = Value::Object(by_key);
            vars.insert("incident".to_string(), json!({ "customFields": by_key }));
            vars.insert("customFields".to_string(), by_key);
        }
    }

    // Episode fields
    if payload.episode_id.is_some() {
        for (k, v) in [
            ("episodeTitle", payload.title.as_str()),
            ("episodeState", state_label.as_str()),
            ("episodeStateColor", state_color.as_str()),
            ("episodeStateTextColor", state_text_color.as_str()),
            ("episodeSeverity", sev_label.as_str()),
            ("episodeSeverityColor", sev_color.as_str()),
            ("episodeSeverityTextColor", sev_text_color.as_str()),
        ] {
            if !v.is_empty() || matches!(k, "episodeTitle" | "episodeState" | "episodeSeverity") {
                email_vars.insert(k.to_string(), json!(v));
                plain_vars.insert(k.to_string(), json!(v));
            }
        }
        email_vars.insert("episodeDescription".to_string(), json!(desc_html));
        plain_vars.insert(
            "episodeDescription".to_string(),
            json!(payload.description_markdown),
        );
    }

    // Scheduled Maintenance fields (both default template keys & custom template keys)
    if payload.scheduled_maintenance_id.is_some() {
        for (k, v) in [
            ("eventTitle", payload.title.as_str()),
            ("scheduledMaintenanceTitle", payload.title.as_str()),
            ("scheduledEventTitle", payload.title.as_str()),
            ("eventState", state_label.as_str()),
            ("scheduledMaintenanceState", state_label.as_str()),
            ("scheduledEventState", state_label.as_str()),
            ("eventStateColor", state_color.as_str()),
            ("eventStateTextColor", state_text_color.as_str()),
        ] {
            if !v.is_empty()
                || matches!(
                    k,
                    "eventTitle"
                        | "scheduledMaintenanceTitle"
                        | "scheduledEventTitle"
                        | "eventState"
                        | "scheduledMaintenanceState"
                        | "scheduledEventState"
                )
            {
                email_vars.insert(k.to_string(), json!(v));
                plain_vars.insert(k.to_string(), json!(v));
            }
        }
        email_vars.insert("eventDescription".to_string(), json!(desc_html));
        email_vars.insert(
            "scheduledMaintenanceDescription".to_string(),
            json!(desc_html),
        );
        email_vars.insert("scheduledEventDescription".to_string(), json!(desc_html));
        email_vars.insert(
            "scheduledAt".to_string(),
            json!(dates_in_html(&scheduled_at)),
        );
        email_vars.insert("scheduledStartTime".to_string(), json!(scheduled_start));
        email_vars.insert("scheduledEndTime".to_string(), json!(scheduled_end));

        plain_vars.insert(
            "eventDescription".to_string(),
            json!(payload.description_markdown),
        );
        plain_vars.insert(
            "scheduledMaintenanceDescription".to_string(),
            json!(payload.description_markdown),
        );
        plain_vars.insert(
            "scheduledEventDescription".to_string(),
            json!(payload.description_markdown),
        );
        plain_vars.insert("scheduledAt".to_string(), json!(scheduled_at.join(", ")));
        plain_vars.insert("scheduledStartTime".to_string(), json!(scheduled_start));
        plain_vars.insert("scheduledEndTime".to_string(), json!(scheduled_end));
    }

    // Announcement fields
    if payload.announcement_id.is_some() {
        email_vars.insert("announcementTitle".to_string(), json!(payload.title));
        email_vars.insert("announcementDescription".to_string(), json!(desc_html));
        plain_vars.insert("announcementTitle".to_string(), json!(payload.title));
        plain_vars.insert(
            "announcementDescription".to_string(),
            json!(payload.description_markdown),
        );
    }

    (email_vars, plain_vars)
}

#[derive(Debug, Clone)]
pub(super) struct LocalizedDefaultCopy {
    pub(super) email_subject: String,
    pub(super) sms_body: String,
    pub(super) slack_text: String,
    pub(super) teams_title: String,
    pub(super) teams_markdown: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_localized_default_copy(
    kind: SubscriberNotificationJobKind,
    page: &LoadedStatusPage,
    payload: &EventNotificationPayload,
    resources_names: &[String],
    details_url: &str,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
    is_reminder: bool,
) -> LocalizedDefaultCopy {
    let state = payload
        .state_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| translator.translate_text("Updated"));
    let severity = payload.severity_name.as_deref().unwrap_or("");
    let none_label = translator.translate_text("None");
    let resources_plain = if resources_names.is_empty() {
        none_label
    } else {
        resources_names.join(", ")
    };

    let base_subject =
        match kind {
            SubscriberNotificationJobKind::IncidentCreated
            | SubscriberNotificationJobKind::EpisodeCreated => {
                translator.translate_template("[Incident] {{title}}", &[("title", &payload.title)])
            }
            SubscriberNotificationJobKind::IncidentPostmortemPublished => translator
                .translate_template("[Postmortem] {{title}}", &[("title", &payload.title)]),
            SubscriberNotificationJobKind::IncidentNoteCreated
            | SubscriberNotificationJobKind::EpisodeNoteCreated => translator
                .translate_template("[Incident Update] {{title}}", &[("title", &payload.title)]),
            SubscriberNotificationJobKind::IncidentNoteUpdated
            | SubscriberNotificationJobKind::EpisodeNoteUpdated => translator.translate_template(
                "[Incident Note Updated] {{title}}",
                &[("title", &payload.title)],
            ),
            SubscriberNotificationJobKind::IncidentStateChanged
            | SubscriberNotificationJobKind::EpisodeStateChanged => translator.translate_template(
                "[Incident {{state}}] {{title}}",
                &[("state", &state), ("title", &payload.title)],
            ),
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated => translator
                .translate_template(
                    "[Scheduled Maintenance] {{title}}",
                    &[("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated => translator
                .translate_template(
                    "[Scheduled Maintenance Update] {{title}}",
                    &[("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated => translator
                .translate_template(
                    "[Scheduled Maintenance Note Updated] {{title}}",
                    &[("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged => translator
                .translate_template(
                    "[Scheduled Maintenance {{state}}] {{title}}",
                    &[("state", &state), ("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::AnnouncementCreated => translator
                .translate_template("[Announcement] {{title}}", &[("title", &payload.title)]),
            SubscriberNotificationJobKind::AnnouncementUpdated => translator.translate_template(
                "[Announcement Updated] {{title}}",
                &[("title", &payload.title)],
            ),
        };
    let subject_with_prefix = if is_reminder {
        format!("[Reminder] {base_subject}")
    } else {
        base_subject
    };
    let email_subject = format!("{} - {}", page.name, subject_with_prefix);

    let sms_links = translator.translate_template(
        "Details: {{detailsUrl}}. Unsub: {{unsubscribeUrl}}",
        &[
            ("detailsUrl", details_url),
            ("unsubscribeUrl", unsubscribe_url),
        ],
    );
    let sms_lead = match kind {
        SubscriberNotificationJobKind::IncidentCreated
        | SubscriberNotificationJobKind::EpisodeCreated => translator.translate_template(
            "Incident {{title}} ({{severity}}) on {{statusPageName}}. Impact: {{resources}}.",
            &[
                ("title", &payload.title),
                ("severity", severity),
                ("statusPageName", &page.name),
                ("resources", &resources_plain),
            ],
        ),
        SubscriberNotificationJobKind::IncidentPostmortemPublished => translator
            .translate_template(
            "Postmortem: {{title}} ({{severity}}) on {{statusPageName}}. Impact: {{resources}}.",
            &[
                ("title", &payload.title),
                ("severity", severity),
                ("statusPageName", &page.name),
                ("resources", &resources_plain),
            ],
        ),
        SubscriberNotificationJobKind::IncidentNoteCreated
        | SubscriberNotificationJobKind::IncidentNoteUpdated
        | SubscriberNotificationJobKind::EpisodeNoteCreated
        | SubscriberNotificationJobKind::EpisodeNoteUpdated => {
            let head = translator.translate_template(
                "Incident update: {{title}} on {{statusPageName}}.",
                &[("title", &payload.title), ("statusPageName", &page.name)],
            );
            let sub = if matches!(
                kind,
                SubscriberNotificationJobKind::IncidentNoteUpdated
                    | SubscriberNotificationJobKind::EpisodeNoteUpdated
            ) {
                translator.translate_text("A note has been updated.")
            } else {
                translator.translate_text("A new note is posted.")
            };
            format!("{head} {sub}")
        }
        SubscriberNotificationJobKind::IncidentStateChanged
        | SubscriberNotificationJobKind::EpisodeStateChanged => translator.translate_template(
            "Incident {{title}} on {{statusPageName}} is {{state}}.",
            &[
                ("title", &payload.title),
                ("statusPageName", &page.name),
                ("state", &state),
            ],
        ),
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            if resources_names.is_empty() {
                translator.translate_template(
                    "Scheduled Maintenance: {{title}} on {{statusPageName}}.",
                    &[("title", &payload.title), ("statusPageName", &page.name)],
                )
            } else {
                translator.translate_template(
                    "Scheduled Maintenance: {{title}} on {{statusPageName}}. Impact: {{resources}}.",
                    &[
                        ("title", &payload.title),
                        ("statusPageName", &page.name),
                        ("resources", &resources_plain),
                    ],
                )
            }
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated => translator
            .translate_template(
                "Maintenance update: {{title}} on {{statusPageName}}.",
                &[("title", &payload.title), ("statusPageName", &page.name)],
            ),
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated => translator
            .translate_template(
                "Maintenance note updated: {{title}} on {{statusPageName}}.",
                &[("title", &payload.title), ("statusPageName", &page.name)],
            ),
        SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged => translator
            .translate_template(
                "Maintenance {{title}} on {{statusPageName}} is {{state}}.",
                &[
                    ("title", &payload.title),
                    ("statusPageName", &page.name),
                    ("state", &state),
                ],
            ),
        SubscriberNotificationJobKind::AnnouncementCreated => translator.translate_template(
            "Announcement {{title}} on {{statusPageName}}.",
            &[("title", &payload.title), ("statusPageName", &page.name)],
        ),
        SubscriberNotificationJobKind::AnnouncementUpdated => translator.translate_template(
            "Announcement updated: {{title}} on {{statusPageName}}.",
            &[("title", &payload.title), ("statusPageName", &page.name)],
        ),
    };
    let sms_body = format!("{sms_lead} {sms_links}");

    let view_label = translator.translate_text("View Status Page");
    let unsub_label = translator.translate_text("Unsubscribe");
    let resources_label = translator.translate_text("Resources Affected:");
    let severity_label = translator.translate_text("Severity:");
    let status_label = translator.translate_text("Status:");
    // When a scheduled maintenance starts, in its announcement and its reminders.
    let scheduled_date = payload
        .starts_at
        .filter(|_| kind == SubscriberNotificationJobKind::ScheduledMaintenanceCreated)
        .map(|at| friendly_server_date(at, translator.language()));
    let date_label = translator.translate_text("Scheduled Date:");
    // The incident's custom fields marked to be included, one per line.
    let custom_fields = payload
        .incident_custom_fields
        .markdown_lines(&page.subscriber_timezones);

    let summary_slack = markdown_to_slack_mrkdwn(&payload.summary_markdown);
    let mut slack_parts = vec![format!("*{}* — {}", page.name, subject_with_prefix)];
    if let Some(date) = &scheduled_date {
        slack_parts.push(format!("*{date_label}* {date}"));
    }
    if !resources_names.is_empty() {
        slack_parts.push(format!("*{resources_label}* {resources_plain}"));
    }
    if !severity.is_empty() {
        slack_parts.push(format!("*{severity_label}* {severity}"));
    }
    if !state.is_empty()
        && matches!(
            kind,
            SubscriberNotificationJobKind::IncidentStateChanged
                | SubscriberNotificationJobKind::EpisodeStateChanged
                | SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged
        )
    {
        slack_parts.push(format!("*{status_label}* {state}"));
    }
    if !summary_slack.trim().is_empty() {
        slack_parts.push(summary_slack);
    }
    slack_parts.extend(
        custom_fields
            .iter()
            .map(|line| markdown_to_slack_mrkdwn(line)),
    );
    slack_parts.push(format!(
        "<{details_url}|{view_label}> | <{unsubscribe_url}|{unsub_label}>"
    ));
    let slack_text = slack_parts.join("\n");

    let mut teams_parts = vec![format!("**{}** — {}", page.name, subject_with_prefix)];
    if let Some(date) = &scheduled_date {
        teams_parts.push(format!("**{date_label}** {date}"));
    }
    if !resources_names.is_empty() {
        teams_parts.push(format!("**{resources_label}** {resources_plain}"));
    }
    if !severity.is_empty() {
        teams_parts.push(format!("**{severity_label}** {severity}"));
    }
    if !state.is_empty()
        && matches!(
            kind,
            SubscriberNotificationJobKind::IncidentStateChanged
                | SubscriberNotificationJobKind::EpisodeStateChanged
                | SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged
        )
    {
        teams_parts.push(format!("**{status_label}** {state}"));
    }
    if !payload.summary_markdown.trim().is_empty() {
        teams_parts.push(payload.summary_markdown.clone());
    }
    teams_parts.extend(custom_fields);
    teams_parts.push(format!(
        "[{view_label}]({details_url}) | [{unsub_label}]({unsubscribe_url})"
    ));
    let teams_markdown = teams_parts.join("\n\n");

    LocalizedDefaultCopy {
        email_subject,
        sms_body,
        slack_text,
        teams_title: subject_with_prefix,
        teams_markdown,
    }
}

/// Builds the subscriber webhook JSON payload matching Node's documented `data`
/// fields for every event kind while keeping the concise alias fields beside them.
pub(super) fn build_subscriber_webhook_payload(
    kind: SubscriberNotificationJobKind,
    page: &LoadedStatusPage,
    payload: &EventNotificationPayload,
    resources_plain: &str,
    details_url: &str,
    unsubscribe_url: &str,
) -> Value {
    let meta = kind.meta();
    let mut data = Map::new();

    if let Some(inc_id) = payload.incident_id {
        data.insert("incidentId".to_string(), json!(inc_id.to_string()));
        data.insert("incidentNumber".to_string(), json!(payload.incident_number));
        data.insert("incidentTitle".to_string(), json!(payload.title));
        data.insert(
            "incidentDescription".to_string(),
            json!(payload.description_markdown),
        );
        data.insert(
            "incidentSeverity".to_string(),
            json!(payload.severity_name.as_deref().unwrap_or("")),
        );
        if let Some(ref st) = payload.state_name {
            data.insert("incidentState".to_string(), json!(st));
        }
        data.insert("resourcesAffected".to_string(), json!(resources_plain));
        data.insert(
            "customFields".to_string(),
            Value::Object(payload.incident_custom_fields.webhook_fields()),
        );
        if let Some(ref pm) = payload.postmortem_markdown {
            data.insert("postmortemNote".to_string(), json!(pm));
        }
        if let Some(ref note) = payload.note_markdown {
            data.insert("note".to_string(), json!(note));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
        data.insert("state".to_string(), json!(payload.state_name));
        data.insert("severity".to_string(), json!(payload.severity_name));
    } else if let Some(ep_id) = payload.episode_id {
        data.insert("episodeId".to_string(), json!(ep_id.to_string()));
        data.insert("episodeTitle".to_string(), json!(payload.title));
        data.insert(
            "episodeDescription".to_string(),
            json!(payload.description_markdown),
        );
        data.insert(
            "incidentSeverity".to_string(),
            json!(payload.severity_name.as_deref().unwrap_or("")),
        );
        if let Some(ref st) = payload.state_name {
            data.insert("incidentState".to_string(), json!(st));
        }
        data.insert("resourcesAffected".to_string(), json!(resources_plain));
        if let Some(ref note) = payload.note_markdown {
            data.insert("note".to_string(), json!(note));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
        data.insert("state".to_string(), json!(payload.state_name));
        data.insert("severity".to_string(), json!(payload.severity_name));
    } else if let Some(sm_id) = payload.scheduled_maintenance_id {
        data.insert(
            "scheduledMaintenanceId".to_string(),
            json!(sm_id.to_string()),
        );
        data.insert(
            "scheduledMaintenanceTitle".to_string(),
            json!(payload.title),
        );
        data.insert(
            "scheduledMaintenanceDescription".to_string(),
            json!(payload.description_markdown),
        );
        if let Some(ref st) = payload.state_name {
            data.insert("scheduledMaintenanceState".to_string(), json!(st));
        }
        for (name, at) in [
            ("scheduledStartTime", payload.starts_at),
            ("scheduledEndTime", payload.ends_at),
        ] {
            let date = at.map(|at| friendly_server_date(at, "en"));
            data.insert(name.to_string(), json!(date.unwrap_or_default()));
        }
        data.insert(
            "startsAt".to_string(),
            json!(payload.starts_at.map(|d| d.to_rfc3339())),
        );
        data.insert(
            "endsAt".to_string(),
            json!(payload.ends_at.map(|d| d.to_rfc3339())),
        );
        data.insert("resourcesAffected".to_string(), json!(resources_plain));
        if let Some(ref note) = payload.note_markdown {
            data.insert("note".to_string(), json!(note));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
        data.insert("state".to_string(), json!(payload.state_name));
    } else if let Some(ann_id) = payload.announcement_id {
        data.insert("announcementId".to_string(), json!(ann_id.to_string()));
        data.insert("announcementTitle".to_string(), json!(payload.title));
        data.insert(
            "announcementDescription".to_string(),
            json!(payload.description_markdown),
        );
        if !resources_plain.is_empty() {
            data.insert("resourcesAffected".to_string(), json!(resources_plain));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
    }

    data.insert("detailsUrl".to_string(), json!(details_url));

    json!({
        "eventType": meta.webhook_event_type,
        "statusPageId": page.id.to_string(),
        "statusPageName": page.name,
        "statusPageUrl": page.url,
        "unsubscribeUrl": unsubscribe_url,
        "data": Value::Object(data),
    })
}

struct PageDeliveryShared<'a> {
    deps: &'a ExecutorDeps,
    dispatcher: &'a ChannelDispatcher,
    kind: SubscriberNotificationJobKind,
    meta: JobMetadata,
    payload: &'a EventNotificationPayload,
    deadline: &'a JobDeadline,
    send_window_deadline: Instant,
    is_reminder: bool,
    use_dedupe: bool,
    concurrency: usize,
    allow_private_team_webhooks: bool,
    affected_status_pages: &'a str,
    dedupe_emails: Arc<TokioMutex<HashSet<String>>>,
    dedupe_phones: Arc<TokioMutex<HashSet<String>>>,
    slack_client: SlackClient,
    teams_client: MicrosoftTeamsClient,
}

struct PageTemplates {
    custom_smtp_server: Option<EmailServer>,
    custom_email_tpl: Option<CustomTemplateRow>,
    custom_sms_tpl: Option<CustomTemplateRow>,
    custom_slack_tpl: Option<CustomTemplateRow>,
    custom_teams_tpl: Option<CustomTemplateRow>,
}

pub(super) async fn deliver_event_to_subscribers(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    kind: SubscriberNotificationJobKind,
    payload: &EventNotificationPayload,
    deadline: &JobDeadline,
    is_reminder: bool,
) -> Result<DeliveryReport, String> {
    let meta = kind.meta();
    let send_window_deadline = Instant::now() + SUBSCRIBER_SEND_WINDOW;

    // The pages to tell, with the resources each lists that the event affects.
    // An incident or an episode reaches them through its incidents' monitors,
    // each narrowed by its status page scope; email and SMS then go once per
    // address across pages when one of the incidents is scoped.
    let (resources_by_page, candidate_page_ids, use_dedupe) =
        if let Some(ref reaches) = payload.incident_reaches {
            let reached = resolve_pages_for_reaches(
                &deps.pool,
                payload.project_id,
                reaches,
                payload.incident_id.is_some(),
            )
            .await
            .map_err(|e| format!("failed to resolve status page resources: {e}"))?;
            let page_ids: Vec<Uuid> = reached.resources_by_page.keys().copied().collect();
            (reached.resources_by_page, page_ids, reached.is_scoped)
        } else {
            let by_page =
                resolve_resources_by_page(&deps.pool, payload.project_id, &payload.monitor_ids)
                    .await
                    .map_err(|e| format!("failed to resolve status page resources: {e}"))?;
            let page_ids: Vec<Uuid> = payload
                .explicit_page_ids
                .clone()
                .unwrap_or_else(|| by_page.keys().copied().collect());
            (by_page, page_ids, false)
        };

    let pages = load_eligible_status_pages(
        &deps.pool,
        &deps.public_base_url(),
        payload.project_id,
        &candidate_page_ids,
        meta.visibility_col,
    )
    .await
    .map_err(|e| format!("failed to load eligible status pages: {e}"))?;

    let affected_status_pages = pages
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    let concurrency = deps
        .env
        .get_non_empty("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_SEND_CONCURRENCY);

    let allow_private_team_webhooks = allows_private_network_webhooks(
        deps.env
            .get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
            .as_deref(),
    );

    let shared = PageDeliveryShared {
        deps,
        dispatcher,
        kind,
        meta,
        payload,
        deadline,
        send_window_deadline,
        is_reminder,
        use_dedupe,
        concurrency,
        allow_private_team_webhooks,
        affected_status_pages: &affected_status_pages,
        dedupe_emails: Arc::new(TokioMutex::new(HashSet::new())),
        dedupe_phones: Arc::new(TokioMutex::new(HashSet::new())),
        slack_client: SlackClient::new("https://slack.com/api", true),
        teams_client: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true),
    };

    let mut report = DeliveryReport::default();
    for page in &pages {
        if !page.send_subscriber_notifications {
            continue;
        }
        let page_id_lower = page.id.to_string().to_ascii_lowercase();
        if payload.already_notified_pages.contains(&page_id_lower) {
            continue;
        }
        if deadline.has_passed() || Instant::now() >= send_window_deadline {
            report.unreached = report.unreached.saturating_add(1);
            break;
        }
        report.pages_attempted = report.pages_attempted.saturating_add(1);

        let page_resources = resources_by_page.get(&page.id).cloned().unwrap_or_default();
        let (page_sent, page_failed, page_unreached) =
            deliver_event_to_page(&shared, page, &page_resources).await?;

        report.total_sent = report.total_sent.saturating_add(page_sent);
        report.total_failed = report.total_failed.saturating_add(page_failed);
        report.unreached = report.unreached.saturating_add(page_unreached);

        // Checkpoint completed page on Incident Created so retries resume cleanly.
        if kind == SubscriberNotificationJobKind::IncidentCreated
            && page_failed == 0
            && page_unreached == 0
        {
            checkpoint_incident_notified_page(&deps.pool, payload.incident_id, &page_id_lower)
                .await;
        }
    }

    Ok(report)
}

async fn load_page_templates(
    shared: &PageDeliveryShared<'_>,
    page: &LoadedStatusPage,
) -> PageTemplates {
    let custom_smtp_server: Option<EmailServer> =
        match (page.smtp_config_id, shared.dispatcher.mail_service()) {
            (Some(smtp_id), Some(mail)) => mail
                .project_smtp_config_server(&smtp_id.to_string())
                .await
                .ok()
                .flatten(),
            _ => None,
        };
    let custom_email_tpl = if custom_smtp_server.is_some() {
        load_custom_template(
            &shared.deps.pool,
            shared.payload.project_id,
            page.id,
            shared.meta.custom_template_event_type,
            "Email",
        )
        .await
    } else {
        None
    };
    let custom_sms_tpl = load_custom_template(
        &shared.deps.pool,
        shared.payload.project_id,
        page.id,
        shared.meta.custom_template_event_type,
        "SMS",
    )
    .await;
    let custom_slack_tpl = load_custom_template(
        &shared.deps.pool,
        shared.payload.project_id,
        page.id,
        shared.meta.custom_template_event_type,
        "Slack",
    )
    .await;
    let custom_teams_tpl = load_custom_template(
        &shared.deps.pool,
        shared.payload.project_id,
        page.id,
        shared.meta.custom_template_event_type,
        "Microsoft Teams",
    )
    .await;
    PageTemplates {
        custom_smtp_server,
        custom_email_tpl,
        custom_sms_tpl,
        custom_slack_tpl,
        custom_teams_tpl,
    }
}

async fn deliver_event_to_page(
    shared: &PageDeliveryShared<'_>,
    page: &LoadedStatusPage,
    page_resources: &[(Uuid, String)],
) -> Result<(u64, u64, u64), String> {
    let affected_res_ids: HashSet<Uuid> = page_resources.iter().map(|(id, _)| *id).collect();
    let resources_names: Vec<String> = page_resources.iter().map(|(_, n)| n.clone()).collect();
    let resources_plain = resources_names.join(", ");
    let templates = load_page_templates(shared, page).await;
    let details_url = format!(
        "{}{}",
        page.url.trim_end_matches('/'),
        shared.payload.details_path
    );
    let is_announcement_without_resources = matches!(
        shared.kind,
        SubscriberNotificationJobKind::AnnouncementCreated
            | SubscriberNotificationJobKind::AnnouncementUpdated
    ) && affected_res_ids.is_empty();

    let category_ids: HashSet<Uuid> = if let Some(incident_id) = shared.payload.incident_id {
        sqlx::query_scalar::<_, Uuid>(r#"SELECT c."_id" FROM "StatusPageIncidentCategory" c
                JOIN "IncidentLabel" il ON il."labelId" = c."labelId"
                WHERE il."incidentId" = $1 AND c."statusPageId" = $2 AND c."projectId" = $3 AND c."deletedAt" IS NULL"#)
                .bind(incident_id).bind(page.id).bind(shared.payload.project_id).fetch_all(&shared.deps.pool).await
                .map_err(|error| format!("failed to resolve incident categories: {error}"))?.into_iter().collect()
    } else {
        HashSet::new()
    };
    let mut page_sent = 0u64;
    let mut page_failed = 0u64;
    let mut page_unreached = 0u64;
    let mut after_id: Option<Uuid> = None;

    loop {
        let batch = query_subscribers_batch(shared.deps, page, after_id)
            .await
            .map_err(|e| format!("failed to query subscribers batch: {e}"))?;
        let rows_fetched = batch.rows_fetched;
        after_id = batch.last_id;
        if rows_fetched == 0 {
            break;
        }

        let sub_ids: Vec<Uuid> = batch.subscribers.iter().map(|s| s.id).collect();
        let sub_res_map = if page.allow_choose_resources && !sub_ids.is_empty() {
            load_subscriber_resource_ids(&shared.deps.pool, page.id, &sub_ids)
                .await
                .map_err(|e| format!("failed to load subscriber resources: {e}"))?
        } else {
            HashMap::new()
        };

        let eligible: Vec<LoadedSubscriber> = batch
            .subscribers
            .into_iter()
            .filter(|sub| {
                // Uncategorized incidents bypass categories, retaining resource and event rules.
                if !category_matches(
                    page.allow_choose_categories,
                    sub.all_categories,
                    &category_ids,
                    &sub.category_ids,
                ) {
                    return false;
                }
                if page.allow_choose_resources
                    && !sub.is_subscribed_to_all_resources
                    && !is_announcement_without_resources
                {
                    let chosen = sub_res_map.get(&sub.id);
                    let intersects = chosen
                        .is_some_and(|set| set.iter().any(|rid| affected_res_ids.contains(rid)));
                    if !intersects {
                        return false;
                    }
                }
                !(page.allow_choose_event_types
                    && !sub.is_subscribed_to_all_event_types
                    && !sub
                        .event_types
                        .iter()
                        .any(|t| t == shared.meta.status_page_event_type))
            })
            .collect();

        if shared.deadline.has_passed() || Instant::now() >= shared.send_window_deadline {
            page_unreached = page_unreached.saturating_add(eligible.len().max(1) as u64);
            break;
        }

        let results: Vec<(u64, u64, u64)> = stream::iter(eligible)
            .map(|sub| {
                deliver_event_to_single_subscriber(
                    shared,
                    page,
                    &templates,
                    &resources_names,
                    &resources_plain,
                    &details_url,
                    sub,
                )
            })
            .buffer_unordered(shared.concurrency)
            .collect()
            .await;

        for (s, f, u) in results {
            page_sent = page_sent.saturating_add(s);
            page_failed = page_failed.saturating_add(f);
            page_unreached = page_unreached.saturating_add(u);
        }

        if page_unreached > 0
            || rows_fetched < (SUBSCRIBER_BATCH_SIZE as usize)
            || after_id.is_none()
        {
            break;
        }
    }

    Ok((page_sent, page_failed, page_unreached))
}

async fn deliver_event_to_single_subscriber(
    shared: &PageDeliveryShared<'_>,
    page: &LoadedStatusPage,
    templates: &PageTemplates,
    resources_names: &[String],
    resources_plain: &str,
    details_url: &str,
    sub: LoadedSubscriber,
) -> (u64, u64, u64) {
    if shared.deadline.has_passed() || Instant::now() >= shared.send_window_deadline {
        return (0, 0, 1);
    }
    let mut sent = 0u64;
    let mut failed = 0u64;
    let unsubscribe_url = format!(
        "{}/unsubscribe/{}-{}",
        page.url.trim_end_matches('/'),
        sub.id.to_string().to_ascii_lowercase(),
        sub.unsubscribe_token
    );
    let reader_lang = sub
        .language
        .clone()
        .unwrap_or_else(|| page.default_language.clone());
    let translator = ServerTranslator::for_reader(Some(&reader_lang));
    let vars_in = |translator: &ServerTranslator| {
        build_event_template_vars(
            shared.kind,
            page,
            shared.payload,
            resources_names,
            shared.affected_status_pages,
            details_url,
            &unsubscribe_url,
            translator,
        )
    };
    // OneUptime's own email is in the subscriber's language. A page's own
    // template is one text for all: its values are in the page's language
    // (`SubscriberTemplateValues`).
    let (email_vars, _) = vars_in(&translator);
    let (template_email_vars, template_plain_vars) =
        vars_in(&ServerTranslator::for_reader(Some(&page.default_language)));
    let copy = build_localized_default_copy(
        shared.kind,
        page,
        shared.payload,
        resources_names,
        details_url,
        &unsubscribe_url,
        &translator,
        shared.is_reminder,
    );

    let about = NotificationAbout {
        project_id: Some(shared.payload.project_id),
        incident_id: shared.payload.incident_id,
        scheduled_maintenance_id: shared.payload.scheduled_maintenance_id,
        status_page_id: Some(page.id),
        status_page_announcement_id: shared.payload.announcement_id,
        project_call_sms_config_id: page.call_sms_config_id,
        // The page's own SMS config or the server's, never the project's default.
        is_to_status_page_subscriber: true,
        ..NotificationAbout::default()
    };

    if let Some(ref to_email) = sub.email {
        let (s, f) = deliver_subscriber_email(
            shared,
            templates,
            to_email,
            &reader_lang,
            &email_vars,
            &template_email_vars,
            &template_plain_vars,
            &copy,
            &about,
        )
        .await;
        sent += s;
        failed += f;
    }

    if let Some(ref phone) = sub.phone {
        let (s, f) = deliver_subscriber_sms(
            shared,
            templates,
            phone,
            &template_plain_vars,
            &copy,
            &about,
        )
        .await;
        sent += s;
        failed += f;
    }

    if let Some(ref wh_url) = sub.webhook {
        let (s, f) = deliver_subscriber_webhook(
            shared,
            page,
            wh_url,
            sub.is_added_by_team,
            resources_plain,
            details_url,
            &unsubscribe_url,
        )
        .await;
        sent += s;
        failed += f;
    }

    if let Some(ref slack_url) = sub.slack_webhook {
        let (s, f) =
            deliver_subscriber_slack(shared, templates, slack_url, &template_plain_vars, &copy)
                .await;
        sent += s;
        failed += f;
    }

    if let Some(ref teams_url) = sub.teams_webhook {
        let (s, f) =
            deliver_subscriber_teams(shared, templates, teams_url, &template_plain_vars, &copy)
                .await;
        sent += s;
        failed += f;
    }

    (sent, failed, 0)
}

#[allow(clippy::too_many_arguments)]
async fn deliver_subscriber_email(
    shared: &PageDeliveryShared<'_>,
    templates: &PageTemplates,
    to_email: &str,
    reader_lang: &str,
    email_vars: &Map<String, Value>,
    template_email_vars: &Map<String, Value>,
    template_plain_vars: &Map<String, Value>,
    copy: &LocalizedDefaultCopy,
    about: &NotificationAbout,
) -> (u64, u64) {
    let norm = to_email.trim().to_ascii_lowercase();
    let proceed = if shared.use_dedupe {
        shared.dedupe_emails.lock().await.insert(norm.clone())
    } else {
        true
    };
    if !proceed {
        return (0, 0);
    }
    let envelope = if let Some(ref tpl) = templates.custom_email_tpl {
        let safe_keys = HashSet::from([
            "resourcesAffected",
            "incidentDescription",
            "postmortemNote",
            "incidentPostmortem",
            "episodeDescription",
            "eventDescription",
            "scheduledMaintenanceDescription",
            "scheduledEventDescription",
            "announcementDescription",
            "note",
            "postedNote",
            "postedAt",
            "scheduledAt",
            "subscriberEmailNotificationFooterText",
        ]);
        let compiled_body =
            compile_email_body_template(&tpl.template_body, template_email_vars, &safe_keys);
        let compiled_subj = tpl
            .email_subject
            .as_deref()
            .map(|s| compile_plain_template(s, template_plain_vars))
            .unwrap_or_else(|| copy.email_subject.clone());
        let mut blank_vars = Map::new();
        blank_vars.insert("body".to_string(), json!(compiled_body));
        EmailEnvelope {
            subject: compiled_subj,
            is_subject_literal: true,
            template_type: Some("BlankTemplate.hbs".to_string()),
            vars: blank_vars,
            body: None,
            language: None,
        }
    } else {
        EmailEnvelope {
            subject: copy.email_subject.clone(),
            is_subject_literal: true,
            template_type: Some(shared.meta.default_hbs_template.to_string()),
            vars: email_vars.clone(),
            body: None,
            language: (reader_lang != "en").then_some(reader_lang.to_string()),
        }
    };
    let out = shared
        .dispatcher
        .send_email(
            to_email,
            envelope,
            about,
            templates.custom_smtp_server.clone(),
        )
        .await;
    if out.sent {
        (1, 0)
    } else {
        if shared.use_dedupe {
            shared.dedupe_emails.lock().await.remove(&norm);
        }
        (0, 1)
    }
}

async fn deliver_subscriber_sms(
    shared: &PageDeliveryShared<'_>,
    templates: &PageTemplates,
    phone: &str,
    template_plain_vars: &Map<String, Value>,
    copy: &LocalizedDefaultCopy,
    about: &NotificationAbout,
) -> (u64, u64) {
    let norm = normalize_phone_key(phone);
    let proceed = if shared.use_dedupe {
        shared.dedupe_phones.lock().await.insert(norm.clone())
    } else {
        true
    };
    if !proceed {
        return (0, 0);
    }
    let sms_body = if let Some(ref tpl) = templates.custom_sms_tpl {
        compile_plain_template(&tpl.template_body, template_plain_vars)
    } else {
        copy.sms_body.clone()
    };
    let out = shared.dispatcher.send_sms(phone, &sms_body, about).await;
    if out.sent {
        (1, 0)
    } else {
        if shared.use_dedupe {
            shared.dedupe_phones.lock().await.remove(&norm);
        }
        (0, 1)
    }
}

async fn deliver_subscriber_webhook(
    shared: &PageDeliveryShared<'_>,
    page: &LoadedStatusPage,
    wh_url: &str,
    is_added_by_team: bool,
    resources_plain: &str,
    details_url: &str,
    unsubscribe_url: &str,
) -> (u64, u64) {
    let body = build_subscriber_webhook_payload(
        shared.kind,
        page,
        shared.payload,
        resources_plain,
        details_url,
        unsubscribe_url,
    );
    let ssrf = if is_added_by_team && shared.allow_private_team_webhooks {
        SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        }
    } else {
        SsrfPolicy::default()
    };
    let dispatch = start_subscriber_post(
        DeliveryChannel::Webhook,
        DeliveryProvider::Webhook,
        DeliveryDestination::StatusPageSubscriber,
    );
    let delivered = send_unsigned_subscriber_webhook(wh_url, &body, &ssrf).await;
    count_subscriber_post(dispatch, delivered);
    if delivered {
        (1, 0)
    } else {
        (0, 1)
    }
}

async fn deliver_subscriber_slack(
    shared: &PageDeliveryShared<'_>,
    templates: &PageTemplates,
    slack_url: &str,
    template_plain_vars: &Map<String, Value>,
    copy: &LocalizedDefaultCopy,
) -> (u64, u64) {
    let text = if let Some(ref tpl) = templates.custom_slack_tpl {
        markdown_to_slack_mrkdwn(&compile_plain_template(
            &tpl.template_body,
            template_plain_vars,
        ))
    } else {
        copy.slack_text.clone()
    };
    let dispatch = start_subscriber_post(
        DeliveryChannel::Slack,
        DeliveryProvider::Slack,
        DeliveryDestination::IncomingWebhook,
    );
    let ok = if is_valid_slack_incoming_webhook_url(slack_url) {
        let blocks = vec![json!({
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": text.chars().take(3000).collect::<String>(),
            }
        })];
        shared
            .slack_client
            .send_incoming_webhook(slack_url, &text, Some(&blocks))
            .await
            .is_ok()
    } else {
        false
    };
    count_subscriber_post(dispatch, ok);
    if ok {
        (1, 0)
    } else {
        (0, 1)
    }
}

async fn deliver_subscriber_teams(
    shared: &PageDeliveryShared<'_>,
    templates: &PageTemplates,
    teams_url: &str,
    template_plain_vars: &Map<String, Value>,
    copy: &LocalizedDefaultCopy,
) -> (u64, u64) {
    let md = if let Some(ref tpl) = templates.custom_teams_tpl {
        compile_plain_template(&tpl.template_body, template_plain_vars)
    } else {
        copy.teams_markdown.clone()
    };
    let dispatch = start_subscriber_post(
        DeliveryChannel::MicrosoftTeams,
        DeliveryProvider::MicrosoftTeams,
        DeliveryDestination::IncomingWebhook,
    );
    let ok = if is_valid_teams_incoming_webhook_url(teams_url) {
        shared
            .teams_client
            .send_incoming_webhook(teams_url, &copy.teams_title, &md)
            .await
            .is_ok()
    } else {
        false
    };
    count_subscriber_post(dispatch, ok);
    if ok {
        (1, 0)
    } else {
        (0, 1)
    }
}

async fn checkpoint_incident_notified_page(
    pool: &PgPool,
    incident_id: Option<Uuid>,
    page_id_lower: &str,
) {
    if let Some(inc_id) = incident_id {
        let _ = sqlx::query(
            r#"UPDATE "Incident"
               SET "statusPagesNotifiedOnCreation" =
                   CASE
                       WHEN jsonb_typeof("statusPagesNotifiedOnCreation") = 'array'
                       THEN "statusPagesNotifiedOnCreation" || to_jsonb($2::text)
                       ELSE jsonb_build_array($2::text)
                   END,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .bind(page_id_lower)
        .execute(pool)
        .await;
    }
}

/// One post to a status page subscriber's own endpoint - its webhook, its Slack or Microsoft
/// Teams incoming webhook - as its request is about to be made, as the Node release's
/// `StatusPageSubscriberWebhookUtil` and `measureIncomingWebhookPost` started it: on the
/// subscriber's own endpoint, never an on-call page.
pub(super) fn start_subscriber_post(
    channel: DeliveryChannel,
    provider: DeliveryProvider,
    destination: DeliveryDestination,
) -> DeliveryDispatch {
    DeliveryDispatch::start(channel)
        .via(provider)
        .to_destination(destination)
        .on_settings(DeliveryConfig::Project)
}

/// Counts the post `dispatch` started for OneUptime Health > Delivery and
/// `notification.send.count`: delivered only when the endpoint took it.
pub(super) fn count_subscriber_post(mut dispatch: DeliveryDispatch, delivered: bool) {
    dispatch.end_as_sent(delivered);
}

pub(super) async fn send_unsigned_subscriber_webhook(
    raw_url: &str,
    payload: &Value,
    ssrf_policy: &SsrfPolicy,
) -> bool {
    let Ok(ips) = resolve_url_ips(raw_url).await else {
        return false;
    };
    let Ok(validated) = ssrf_policy.validate_url_and_ips(raw_url, &ips) else {
        return false;
    };
    let mut builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WEBHOOK_ATTEMPT_TIMEOUT);
    if let Some(url::Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, ips)));
    }
    let Ok(client) = builder.build() else {
        return false;
    };
    for attempt in 0..WEBHOOK_MAX_ATTEMPTS {
        match client
            .post(raw_url)
            .header(reqwest::header::USER_AGENT, "OneUptime-Webhook/1.0")
            .json(payload)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => return true,
            _ => {
                if attempt + 1 < WEBHOOK_MAX_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(250 * (1u64 << attempt))).await;
                }
            }
        }
    }
    false
}

pub(super) async fn write_subscriber_notification_feed(
    pool: &PgPool,
    payload: &EventNotificationPayload,
    status: &str,
    message: &str,
) {
    let color = if status == "Success" {
        "#3b82f6"
    } else if status == "Skipped" {
        "#eab308"
    } else {
        "#ef4444"
    };
    if let Some(inc_id) = payload.incident_id {
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "incidentFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'SubscriberNotificationSent', $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(payload.project_id)
        .bind(inc_id)
        .bind(message)
        .bind(color)
        .execute(pool)
        .await;
    } else if let Some(ep_id) = payload.episode_id {
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentEpisodeFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentEpisodeId",
                   "incidentEpisodeFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'SubscriberNotificationSent', $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(payload.project_id)
        .bind(ep_id)
        .bind(message)
        .bind(color)
        .execute(pool)
        .await;
    } else if let Some(sm_id) = payload.scheduled_maintenance_id {
        let _ = sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "scheduledMaintenanceId",
                   "scheduledMaintenanceFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'SubscriberNotificationSent', $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(payload.project_id)
        .bind(sm_id)
        .bind(message)
        .bind(color)
        .execute(pool)
        .await;
    }
}
