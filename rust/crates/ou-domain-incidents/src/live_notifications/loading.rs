//! User notification method loading, page record content loading, zero-rule
//! fallback selection, and rule scope resolution for [`LiveNotificationDispatcher`].

use super::{
    DispatchChannel, DispatchTargetMethod, ExecutionMetaRow, LiveNotificationDispatcher,
    LoadedPageRow, PageContent, UserPushRow, GLOBAL_CONFIG_ID, PAGE_RULE_TYPES,
};
use crate::pg::pg_err;
use crate::state::DomainError;
use ou_db_pg::enterprise_features::custom_channels_are_active;
use ou_i18n::{to_supported_language, DEFAULT_LANGUAGE};
use ou_notifications::custom_channel::{
    CustomChannelConfig, MqttChannelConfig, DEFAULT_MQTT_CLIENT_ID_PREFIX, DEFAULT_MQTT_QOS,
    DEFAULT_MQTT_TOPIC_TEMPLATE,
};
use ou_notifications::rules::{
    choose_fallback_methods, is_method_eligible_for_delivery, FallbackChannelPolicy,
    NotificationChannel, UserNotificationMethod, UserRuleEvaluationPolicy, WorkspacePlatform,
};
use ou_notifications::voice_sms::{get_call_voice_for_language, get_spoken_call_voice};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

struct MethodQueryContext<'a> {
    pool: &'a PgPool,
    project_id: Uuid,
    user_id: Uuid,
    policy: UserRuleEvaluationPolicy,
}

async fn load_push_methods(
    ctx: &MethodQueryContext<'_>,
    out: &mut Vec<DispatchTargetMethod>,
) -> Result<(), DomainError> {
    // Push (includes criticalAlertSound, criticalAlertVolume, deviceName for #14415 Finding 3)
    let pushes: Vec<UserPushRow> = sqlx::query_as(
        r#"SELECT "_id", "deviceToken", "deviceType", "deviceName", "isVerified",
                      "isCriticalAlertEnabled", "criticalAlertSound", "criticalAlertVolume"
               FROM "UserPush"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.user_id)
    .fetch_all(ctx.pool)
    .await
    .map_err(pg_err("live_notifications.loading"))?;

    for (id, token, device_type, device_name, is_verified, is_critical, sound, volume) in pushes {
        let method = UserNotificationMethod {
            id: id.to_string(),
            project_id: ctx.project_id.to_string(),
            user_id: ctx.user_id.to_string(),
            channel: NotificationChannel::Push,
            destination: token.clone(),
            is_verified,
            added_by_admin: false,
            is_critical_alert_enabled: is_critical,
        };
        if is_method_eligible_for_delivery(&method, ctx.policy) {
            out.push(DispatchTargetMethod {
                channel: DispatchChannel::Push,
                method_id: id,
                destination: token,
                extra: Some(device_type),
                device_name,
                custom_channel_name: None,
                custom_channel: None,
                secret: None,
                is_critical,
                critical_sound: sound.filter(|s| !s.trim().is_empty()),
                critical_volume: volume.map(|v| v.clamp(0, 100) as u8),
                is_verified,
                added_by_admin: false,
            });
        }
    }
    Ok(())
}

async fn load_admin_capable_methods(
    ctx: &MethodQueryContext<'_>,
    table: &str,
    dest_col: &str,
    channel: DispatchChannel,
    out: &mut Vec<DispatchTargetMethod>,
) -> Result<(), DomainError> {
    let sql = format!(
        r#"SELECT "_id", "{dest_col}", "isVerified", "isAddedByAdmin"
           FROM "{table}"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#
    );
    let rows: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ctx.project_id)
        .bind(ctx.user_id)
        .fetch_all(ctx.pool)
        .await
        .map_err(pg_err("live_notifications.loading"))?;

    for (id, destination, is_verified, added_by_admin) in rows {
        let method = UserNotificationMethod {
            id: id.to_string(),
            project_id: ctx.project_id.to_string(),
            user_id: ctx.user_id.to_string(),
            channel: channel.to_notification_channel(),
            destination: destination.clone(),
            is_verified,
            added_by_admin,
            is_critical_alert_enabled: false,
        };
        if is_method_eligible_for_delivery(&method, ctx.policy) {
            out.push(DispatchTargetMethod {
                channel,
                method_id: id,
                destination,
                extra: None,
                device_name: None,
                custom_channel_name: None,
                custom_channel: None,
                secret: None,
                is_critical: false,
                critical_sound: None,
                critical_volume: None,
                is_verified,
                added_by_admin,
            });
        }
    }
    Ok(())
}

async fn load_optional_dest_methods(
    ctx: &MethodQueryContext<'_>,
    table: &str,
    dest_col: &str,
    channel: DispatchChannel,
    out: &mut Vec<DispatchTargetMethod>,
) -> Result<(), DomainError> {
    let sql = format!(
        r#"SELECT "_id", "{dest_col}", "isVerified"
           FROM "{table}"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#
    );
    let rows: Vec<(Uuid, Option<String>, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ctx.project_id)
        .bind(ctx.user_id)
        .fetch_all(ctx.pool)
        .await
        .map_err(pg_err("live_notifications.loading"))?;

    for (id, dest, is_verified) in rows {
        let Some(destination) = dest.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let method = UserNotificationMethod {
            id: id.to_string(),
            project_id: ctx.project_id.to_string(),
            user_id: ctx.user_id.to_string(),
            channel: channel.to_notification_channel(),
            destination: destination.clone(),
            is_verified,
            added_by_admin: false,
            is_critical_alert_enabled: false,
        };
        if is_method_eligible_for_delivery(&method, ctx.policy) {
            out.push(DispatchTargetMethod {
                channel,
                method_id: id,
                destination,
                extra: None,
                device_name: None,
                custom_channel_name: None,
                custom_channel: None,
                secret: None,
                is_critical: false,
                critical_sound: None,
                critical_volume: None,
                is_verified,
                added_by_admin: false,
            });
        }
    }
    Ok(())
}

fn apply_record_content_row(row: &PgRow, content: &mut PageContent) {
    if let Ok(Some(t)) = row.try_get::<Option<String>, _>("title") {
        if !t.trim().is_empty() {
            content.record_title = t;
        }
    }
    content.record_number = row
        .try_get::<Option<String>, _>("num")
        .ok()
        .flatten()
        .unwrap_or_default();
    content.record_description = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    content.root_cause = row
        .try_get::<Option<String>, _>("rootCause")
        .ok()
        .flatten()
        .unwrap_or_default();
    content.severity_name = row
        .try_get::<Option<String>, _>("sevName")
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Ok(Some(c)) = row.try_get::<Option<String>, _>("sevColor") {
        if !c.trim().is_empty() {
            content.severity_color = c;
        }
    }
    content.state_name = row
        .try_get::<Option<String>, _>("stName")
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Ok(Some(c)) = row.try_get::<Option<String>, _>("stColor") {
        if !c.trim().is_empty() {
            content.state_color = c;
        }
    }
}

impl LiveNotificationDispatcher {
    async fn load_webhook_and_custom_channel_methods(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        out: &mut Vec<DispatchTargetMethod>,
    ) -> Result<(), DomainError> {
        // Webhook (always verified)
        let webhooks: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "webhookUrl", "secret"
               FROM "UserWebhook"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(pg_err("live_notifications.loading"))?;
        for (id, url, secret) in webhooks {
            // The address is kept encrypted at rest, as the secret is.
            let Some(url) = self.decrypt_secret(Some(url)) else {
                tracing::error!(
                    webhook_id = %id,
                    "A webhook notification method cannot be paged: its address cannot be read with this server's ENCRYPTION_SECRET."
                );
                continue;
            };
            out.push(DispatchTargetMethod {
                channel: DispatchChannel::Webhook,
                method_id: id,
                destination: url,
                extra: None,
                device_name: None,
                custom_channel_name: None,
                custom_channel: None,
                secret: self.decrypt_secret(secret),
                is_critical: false,
                critical_sound: None,
                critical_volume: None,
                is_verified: true,
                added_by_admin: false,
            });
        }

        // CustomNotificationChannel (enabled + pageEveryoneByDefault or referenced by a rule).
        // Loads full transport configuration including MQTT settings and deliveryHealth (`A4-T5-11`).
        let custom_rows = sqlx::query(
            r#"SELECT "_id", "name", "transport", "webhookUrl", "secret",
                      "pageEveryoneByDefault", "deliveryHealth",
                      "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                      "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                      "mqttClientCertPem", "mqttClientKeyPem", "mqttCaCertPem"
               FROM "CustomNotificationChannel"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(pg_err("live_notifications.loading"))?;

        for row in custom_rows {
            let id: Uuid = row
                .try_get("_id")
                .map_err(pg_err("live_notifications.loading"))?;
            let name_opt: Option<String> = row.try_get("name").ok().flatten();
            let name = name_opt.clone().unwrap_or_default();
            let transport_raw: String = row
                .try_get::<Option<String>, _>("transport")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "http".to_string());
            let pages_everyone: bool = row.try_get("pageEveryoneByDefault").unwrap_or(false);
            let delivery_health: Option<serde_json::Value> =
                row.try_get("deliveryHealth").ok().flatten();
            let raw_secret: Option<String> = row.try_get("secret").ok().flatten();
            let secret = self.decrypt_secret(raw_secret);
            let is_mqtt = transport_raw.trim().eq_ignore_ascii_case("mqtt");

            let (destination, cfg) = if is_mqtt {
                let raw_broker: Option<String> = row.try_get("mqttBrokerUrl").ok().flatten();
                let Some(broker_url) = self.decrypt_secret(raw_broker) else {
                    continue;
                };
                let topic_template = row
                    .try_get::<Option<String>, _>("mqttTopicTemplate")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| DEFAULT_MQTT_TOPIC_TEMPLATE.to_string());
                let qos = row
                    .try_get::<Option<i32>, _>("mqttQos")
                    .ok()
                    .flatten()
                    .map(|q| q.clamp(0, 2) as u8)
                    .unwrap_or(DEFAULT_MQTT_QOS);
                let retain = row.try_get::<bool, _>("mqttRetain").unwrap_or(false);
                let client_id_prefix = row
                    .try_get::<Option<String>, _>("mqttClientIdPrefix")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| DEFAULT_MQTT_CLIENT_ID_PREFIX.to_string());
                let username = row
                    .try_get::<Option<String>, _>("mqttUsername")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let password = self.decrypt_secret(row.try_get("mqttPassword").ok().flatten());
                let ca_cert_pem = self.decrypt_secret(row.try_get("mqttCaCertPem").ok().flatten());
                let client_cert_pem =
                    self.decrypt_secret(row.try_get("mqttClientCertPem").ok().flatten());
                let client_key_pem =
                    self.decrypt_secret(row.try_get("mqttClientKeyPem").ok().flatten());
                let mqtt = MqttChannelConfig {
                    broker_url: broker_url.clone(),
                    topic_template,
                    qos,
                    retain,
                    client_id_prefix,
                    username,
                    password,
                    ca_cert_pem,
                    client_cert_pem,
                    client_key_pem,
                };
                (
                    broker_url,
                    CustomChannelConfig {
                        id: Some(id),
                        name,
                        transport: "mqtt".to_string(),
                        webhook_url: None,
                        secret: secret.clone(),
                        delivery_health,
                        mqtt: Some(mqtt),
                    },
                )
            } else {
                let raw_url: Option<String> = row.try_get("webhookUrl").ok().flatten();
                let Some(url) = self.decrypt_secret(raw_url) else {
                    continue;
                };
                (
                    url.clone(),
                    CustomChannelConfig {
                        id: Some(id),
                        name,
                        transport: "http".to_string(),
                        webhook_url: Some(url),
                        secret: secret.clone(),
                        delivery_health,
                        mqtt: None,
                    },
                )
            };

            out.push(DispatchTargetMethod {
                channel: DispatchChannel::CustomChannel,
                method_id: id,
                destination,
                extra: Some(if pages_everyone {
                    "everyone".to_string()
                } else {
                    "explicit".to_string()
                }),
                device_name: None,
                custom_channel_name: name_opt,
                custom_channel: Some(cfg),
                secret,
                is_critical: false,
                critical_sound: None,
                critical_volume: None,
                is_verified: true,
                added_by_admin: false,
            });
        }
        Ok(())
    }

    /// Loads eligible personal methods (plus enabled `pageEveryoneByDefault` custom channels)
    /// for `(project_id, user_id)` in fallback priority order.
    pub(super) async fn load_user_methods(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        policy: UserRuleEvaluationPolicy,
    ) -> Result<Vec<DispatchTargetMethod>, DomainError> {
        let ctx = MethodQueryContext {
            pool: &self.pool,
            project_id,
            user_id,
            policy,
        };
        let mut out = Vec::new();
        load_push_methods(&ctx, &mut out).await?;
        load_admin_capable_methods(&ctx, "UserEmail", "email", DispatchChannel::Email, &mut out)
            .await?;
        load_optional_dest_methods(
            &ctx,
            "UserSlack",
            "slackUserId",
            DispatchChannel::Slack,
            &mut out,
        )
        .await?;
        load_optional_dest_methods(
            &ctx,
            "UserMicrosoftTeams",
            "microsoftTeamsUserId",
            DispatchChannel::MicrosoftTeams,
            &mut out,
        )
        .await?;
        load_optional_dest_methods(
            &ctx,
            "UserMattermost",
            "mattermostUserId",
            DispatchChannel::Mattermost,
            &mut out,
        )
        .await?;
        load_admin_capable_methods(&ctx, "UserSMS", "phone", DispatchChannel::Sms, &mut out)
            .await?;
        load_admin_capable_methods(&ctx, "UserCall", "phone", DispatchChannel::Call, &mut out)
            .await?;
        load_admin_capable_methods(
            &ctx,
            "UserWhatsApp",
            "phone",
            DispatchChannel::WhatsApp,
            &mut out,
        )
        .await?;
        load_optional_dest_methods(
            &ctx,
            "UserTelegram",
            "telegramChatId",
            DispatchChannel::Telegram,
            &mut out,
        )
        .await?;
        self.load_webhook_and_custom_channel_methods(project_id, user_id, &mut out)
            .await?;
        Ok(out)
    }

    async fn load_record_content(&self, page: &LoadedPageRow, content: &mut PageContent) {
        if let Some(inc_id) = page.incident_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT i."title", i."description", i."rootCause",
                          COALESCE(NULLIF(BTRIM(i."incidentNumberWithPrefix"), ''), '#' || i."incidentNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor"
                   FROM "Incident" i
                   LEFT JOIN "IncidentSeverity" s ON s."_id" = i."incidentSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .fetch_optional(&self.pool)
            .await
            {
                apply_record_content_row(&row, content);
            }
            if let Ok(monitors) = sqlx::query_scalar::<_, String>(
                r#"SELECT m."name"
                   FROM "IncidentMonitor" im
                   JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
                   WHERE im."incidentId" = $1
                   ORDER BY m."name" ASC"#,
            )
            .bind(inc_id)
            .fetch_all(&self.pool)
            .await
            {
                if !monitors.is_empty() {
                    content.resources_affected = monitors.join(", ");
                }
            }
        } else if let Some(alert_id) = page.alert_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT a."title", a."description", a."rootCause",
                          COALESCE(NULLIF(BTRIM(a."alertNumberWithPrefix"), ''), '#' || a."alertNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor",
                          m."name" AS "monName"
                   FROM "Alert" a
                   LEFT JOIN "AlertSeverity" s ON s."_id" = a."alertSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
                   LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
                   WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .fetch_optional(&self.pool)
            .await
            {
                apply_record_content_row(&row, content);
                content.resources_affected = row
                    .try_get::<Option<String>, _>("monName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
            }
        } else if let Some(ep_id) = page.incident_episode_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT e."title", e."description", e."rootCause",
                          COALESCE(NULLIF(BTRIM(e."episodeNumberWithPrefix"), ''), '#' || e."episodeNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor"
                   FROM "IncidentEpisode" e
                   LEFT JOIN "IncidentSeverity" s ON s."_id" = e."incidentSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId" AND st."deletedAt" IS NULL
                   WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            {
                apply_record_content_row(&row, content);
            }
        } else if let Some(ep_id) = page.alert_episode_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT e."title", e."description", e."rootCause",
                          COALESCE(NULLIF(BTRIM(e."episodeNumberWithPrefix"), ''), '#' || e."episodeNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor"
                   FROM "AlertEpisode" e
                   LEFT JOIN "AlertSeverity" s ON s."_id" = e."alertSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "AlertState" st ON st."_id" = e."currentAlertStateId" AND st."deletedAt" IS NULL
                   WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            {
                apply_record_content_row(&row, content);
            }
        }
    }

    pub(super) async fn load_page_content(
        &self,
        page: &LoadedPageRow,
        message: &str,
    ) -> PageContent {
        let project_row: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "callVoice" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let (project_name, project_call_voice) =
            project_row.unwrap_or_else(|| ("OneUptime".to_string(), None));

        let user_lang_raw: Option<String> = sqlx::query_scalar(
            r#"SELECT "language" FROM "User"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten();
        let user_language = user_lang_raw
            .as_deref()
            .and_then(to_supported_language)
            .unwrap_or(DEFAULT_LANGUAGE)
            .to_string();

        let gc_voice_row: Option<(Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "twilioCallVoice", COALESCE("letProjectsChooseCallVoice", TRUE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let (global_call_voice, let_projects_choose) = gc_voice_row.unwrap_or((None, true));
        let chosen_voice = if let_projects_choose {
            project_call_voice
                .as_deref()
                .and_then(|v| get_spoken_call_voice(Some(v)))
                .or_else(|| {
                    global_call_voice
                        .as_deref()
                        .and_then(|v| get_spoken_call_voice(Some(v)))
                })
        } else {
            global_call_voice
                .as_deref()
                .and_then(|v| get_spoken_call_voice(Some(v)))
        }
        .and_then(|chosen| {
            get_call_voice_for_language(Some(chosen), Some(&user_language))
                .or(Some(chosen))
                .map(|c| c.value.to_string())
        });

        let exec_meta: Option<ExecutionMetaRow> = sqlx::query_as(
            r#"SELECT "pageAgainNumber", "pageMessage", COALESCE("isObserverPage", FALSE), "triggeredByUserId"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.execution_log_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let (page_again_number, page_message, is_observer_page, triggered_by_user_id) =
            exec_meta.unwrap_or((None, None, false, None));

        let triggered_by_name: Option<String> = if let Some(uid) = triggered_by_user_id {
            sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT COALESCE(NULLIF(BTRIM("name"), ''), "email")
                   FROM "User"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .flatten()
        } else {
            None
        };

        let mut content = PageContent {
            project_name,
            user_language,
            call_voice: chosen_voice,
            record_number: String::new(),
            record_title: message.to_string(),
            record_description: String::new(),
            root_cause: String::new(),
            severity_name: String::new(),
            severity_color: "#6b7280".to_string(),
            state_name: String::new(),
            state_color: "#6b7280".to_string(),
            resources_affected: String::new(),
            page_again_number,
            page_message: page_message.filter(|s| !s.trim().is_empty()),
            is_observer_page,
            triggered_by_name,
        };
        self.load_record_content(page, &mut content).await;
        content
    }

    /// Loads `GlobalConfig` + `Project` fallback policy (`FallbackChannelPolicy`)
    /// and selects zero-rule fallback methods via Node's `choose_fallback_methods`
    /// (`#14110`: free channels first, else 1 paid channel SMS->Call->WhatsApp->Telegram,
    /// else 1 Webhook).
    pub(crate) async fn select_zero_rule_fallback<'a>(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        available_methods: &'a [DispatchTargetMethod],
        eval_policy: UserRuleEvaluationPolicy,
    ) -> Result<Vec<&'a DispatchTargetMethod>, DomainError> {
        let push_turned_off: bool = sqlx::query_scalar(
            r#"SELECT COALESCE("disablePushNotifications", FALSE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications.loading"))?
        .unwrap_or(false);

        let proj_flags: Option<(bool, bool, bool, bool)> = sqlx::query_as(
            r#"SELECT COALESCE("enableSmsNotifications", FALSE),
                      COALESCE("enableCallNotifications", FALSE),
                      COALESCE("enableWhatsAppNotifications", FALSE),
                      COALESCE("enableTelegramNotifications", FALSE)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications.loading"))?;

        let broken_workspace_rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "workspaceType"
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "brokenSince" IS NOT NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut not_working_workspaces = HashSet::new();
        for ws in broken_workspace_rows {
            match ws.trim() {
                "Slack" => {
                    not_working_workspaces.insert(WorkspacePlatform::Slack);
                }
                "MicrosoftTeams" | "Microsoft Teams" => {
                    not_working_workspaces.insert(WorkspacePlatform::MicrosoftTeams);
                }
                "Mattermost" => {
                    not_working_workspaces.insert(WorkspacePlatform::Mattermost);
                }
                _ => {}
            }
        }

        let (sms_on, call_on, wa_on, tg_on) = proj_flags.unwrap_or((false, false, false, false));
        let fallback_policy = FallbackChannelPolicy {
            push_notifications_turned_off: push_turned_off,
            not_working_workspaces,
            enable_sms_notifications: sms_on,
            enable_call_notifications: call_on,
            enable_whatsapp_notifications: wa_on,
            enable_telegram_notifications: tg_on,
        };

        // A custom channel pages everyone only while custom channels are active (Node's
        // `getChannelsThatAreOn`, which reads none otherwise).
        let custom_channels_active = custom_channels_are_active(self.enterprise_features.as_ref());
        let rule_methods: Vec<UserNotificationMethod> = available_methods
            .iter()
            .filter(|m| {
                m.channel != DispatchChannel::CustomChannel
                    || (custom_channels_active && m.extra.as_deref() == Some("everyone"))
            })
            .map(|m| UserNotificationMethod {
                id: m.method_id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: m.channel.to_notification_channel(),
                destination: m.destination.clone(),
                is_verified: m.is_verified,
                added_by_admin: m.added_by_admin,
                is_critical_alert_enabled: m.is_critical,
            })
            .collect();

        let chosen = choose_fallback_methods(
            &project_id.to_string(),
            &user_id.to_string(),
            &rule_methods,
            eval_policy,
            &fallback_policy,
        );

        let lookup: HashMap<(DispatchChannel, Uuid), &DispatchTargetMethod> = available_methods
            .iter()
            .map(|m| ((m.channel, m.method_id), m))
            .collect();

        let mut selected = Vec::new();
        for picked in chosen {
            if let Ok(mid) = Uuid::parse_str(&picked.id) {
                let ch = DispatchChannel::from_notification_channel(picked.channel);
                if let Some(&target) = lookup.get(&(ch, mid)) {
                    selected.push(target);
                }
            }
        }
        Ok(selected)
    }

    pub(super) async fn resolve_rule_scope(
        &self,
        page: &LoadedPageRow,
    ) -> Result<(Vec<&'static str>, bool, Option<Uuid>), DomainError> {
        if let Some(inc_id) = page.incident_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "incidentSeverityId" FROM "Incident"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(pg_err("live_notifications.loading"))?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[0]], true, sev));
        }
        if let Some(ep_id) = page.incident_episode_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "incidentSeverityId" FROM "IncidentEpisode"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(pg_err("live_notifications.loading"))?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[1]], true, sev));
        }
        if let Some(alert_id) = page.alert_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "alertSeverityId" FROM "Alert"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(pg_err("live_notifications.loading"))?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[2]], false, sev));
        }
        if let Some(ep_id) = page.alert_episode_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "alertSeverityId" FROM "AlertEpisode"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(pg_err("live_notifications.loading"))?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[3]], false, sev));
        }
        // Test page: scope by `testPageRecordKind` (`Incident` vs `Alert`) and `testPageSeverityId`.
        match page.test_page_record_kind.as_deref() {
            Some(kind) if kind.eq_ignore_ascii_case("Alert") => {
                Ok((vec![PAGE_RULE_TYPES[2]], false, page.test_page_severity_id))
            }
            Some(kind) if kind.eq_ignore_ascii_case("Incident") => {
                Ok((vec![PAGE_RULE_TYPES[0]], true, page.test_page_severity_id))
            }
            _ => Ok((PAGE_RULE_TYPES.to_vec(), true, page.test_page_severity_id)),
        }
    }
}
