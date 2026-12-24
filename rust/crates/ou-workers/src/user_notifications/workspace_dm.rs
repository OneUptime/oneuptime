//! Workspace direct message delivery (Slack, Microsoft Teams, Mattermost) and live-message tracking.

use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch};
use ou_notifications::email_log::clip_text;
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
use super::*;
use ou_notifications::slack::{
    build_slack_blocks, slack_failure_reason, BuiltSlackBlocks, SlackBlockInput,
};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

struct WorkspaceDmPayload<'a> {
    workspace_type: &'a str,
    target_channel_or_user: &'a str,
    title: &'a str,
    markdown_message: &'a str,
    dm_blocks: Option<&'a WorkspaceDirectMessageBlocks>,
}

impl ChannelDispatcher {
    /// Sends a direct message via Slack, Microsoft Teams, or Mattermost, writes
    /// `"WorkspaceNotificationLog"` (`actionType = 'SendMessage'`), and updates
    /// `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_workspace_dm(
        &self,
        workspace_type: &str,
        target_channel_or_user: &str,
        title: &str,
        markdown_message: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        self.send_workspace_dm_with_blocks(
            workspace_type,
            target_channel_or_user,
            title,
            markdown_message,
            None,
            about,
        )
        .await
    }

    /// [`Self::send_workspace_dm`], sending pre-built Slack Block Kit / Microsoft Teams Adaptive
    /// Card payloads (such as approval buttons) when `dm_blocks` is provided, and keeping the sent
    /// message in `"WorkspaceLiveMessage"` when `dm_blocks.live_message_key` is set so later
    /// refreshes edit it in place.
    pub async fn send_workspace_dm_with_blocks(
        &self,
        workspace_type: &str,
        target_channel_or_user: &str,
        title: &str,
        markdown_message: &str,
        dm_blocks: Option<&WorkspaceDirectMessageBlocks>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        // A workspace the counts have no channel for is not counted (`getDeliveryChannel`).
        let channel = workspace_delivery_channel(workspace_type);
        // To one person, through the workspace's own service (`WorkspaceUserNotificationService`).
        let mut delivery = self
            .start_delivery(channel.unwrap_or(DeliveryChannel::Slack), about)
            .via(workspace_delivery_provider(workspace_type))
            .to_destination(DeliveryDestination::DirectMessage)
            .on_settings(DeliveryConfig::Project);
        let outcome = self
            .send_workspace_dm_measured(
                &WorkspaceDmPayload {
                    workspace_type,
                    target_channel_or_user,
                    title,
                    markdown_message,
                    dm_blocks,
                },
                about,
                &mut delivery,
            )
            .await;
        if channel.is_some() {
            delivery.end_as_sent(outcome.sent);
        }
        outcome
    }

    async fn send_workspace_dm_measured(
        &self,
        payload: &WorkspaceDmPayload<'_>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let WorkspaceDmPayload {
            workspace_type,
            target_channel_or_user,
            markdown_message,
            dm_blocks,
            ..
        } = *payload;
        let Some(project_id) = about.project_id else {
            let msg = "Project ID is required for workspace messages.".to_string();
            return ChannelDeliveryOutcome {
                sent: false,
                log_status: "Error".to_string(),
                status_message: msg,
                provider_id: None,
                cost_cents: 0,
            };
        };

        let mut kept_dm_target: Option<(String, String, Option<String>, Option<String>)> = None;
        // A tool the counts have no channel for has no sender either.
        let blocked = match workspace_delivery_channel(workspace_type) {
            Some(channel) => self.blocked_project_reason(channel, about).await,
            None => None,
        };
        if blocked.is_some() {
            delivery.mark_not_sent();
        }

        let send_res: Result<(Option<String>, String), String> = match workspace_type {
            _ if blocked.is_some() => Err(blocked.unwrap_or_default()),
            "Slack" => {
                self.dispatch_slack_dm(
                    project_id,
                    target_channel_or_user,
                    markdown_message,
                    dm_blocks,
                    delivery,
                    &mut kept_dm_target,
                )
                .await
            }
            "MicrosoftTeams" => {
                self.dispatch_teams_dm(project_id, payload, about, &mut kept_dm_target)
                    .await
            }
            "Mattermost" => {
                self.dispatch_mattermost_dm(project_id, target_channel_or_user, markdown_message)
                    .await
            }
            other => Err(format!("Unsupported workspace type: {other}")),
        };

        let (sent, log_status, thread_id, status_message) = match send_res {
            Ok((tid, msg)) => (true, "Success", tid, msg),
            Err(err) => (false, "Error", None, clip_text(&err, MAX_STATUS_MSG_LEN)),
        };

        // Keep sent interactive Slack / Microsoft Teams DMs in `WorkspaceLiveMessage` so
        // `refresh_playbook_approvals` edits every DM copy in place once someone decides
        // (`WorkspaceSecurityPlaybookApprovalMessages.keepDirectMessage`).
        if sent {
            if let (Some(custom), Some(target)) = (dm_blocks, kept_dm_target) {
                self.record_kept_live_dm(project_id, workspace_type, custom, target, about)
                    .await;
            }
        }

        let _ = sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "workspaceType", "actionType", "channelId", "threadId",
                   "message", "status", "statusMessage",
                   "incidentId", "alertId", "alertEpisodeId", "incidentEpisodeId",
                   "monitorId", "scheduledMaintenanceId", "statusPageId",
                   "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, 'SendMessage', $4, $5,
                   $6, $7, $8,
                   $9, $10, $11, $12,
                   $13, $14, $15,
                   $16, $17, $18,
                   $19, $20, $21
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(workspace_type)
        .bind(clip_text(target_channel_or_user, 500))
        .bind(thread_id.as_deref())
        .bind(markdown_message)
        .bind(log_status)
        .bind(clip_text(&status_message, MAX_STATUS_MSG_LEN))
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.alert_episode_id)
        .bind(about.incident_episode_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .execute(&self.pool)
        .await;

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = self
                .record_send_result(tid, tl_status, &status_message)
                .await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id: thread_id,
            cost_cents: 0,
        }
    }

    async fn dispatch_slack_dm(
        &self,
        project_id: Uuid,
        target_channel_or_user: &str,
        markdown_message: &str,
        dm_blocks: Option<&WorkspaceDirectMessageBlocks>,
        delivery: &mut DeliveryDispatch,
        kept_dm_target: &mut Option<(String, String, Option<String>, Option<String>)>,
    ) -> Result<(Option<String>, String), String> {
        let token_row: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "authToken", "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let workspace_project_id = token_row.as_ref().and_then(|(_, wpid)| wpid.clone());
        match self.decrypt_secret(token_row.map(|(tok, _)| tok)) {
            Some(auth_token) => {
                let empty_uploads = HashMap::new();
                let (fallback_text, built) = match dm_blocks {
                    Some(custom) => (
                        custom.notification_text.as_str(),
                        BuiltSlackBlocks {
                            blocks: custom.slack_blocks.clone(),
                            blocks_without_images: custom.slack_blocks.clone(),
                        },
                    ),
                    None => (
                        markdown_message,
                        build_slack_blocks(
                            &[SlackBlockInput::Markdown(markdown_message.to_string())],
                            &empty_uploads,
                            false,
                        ),
                    ),
                };
                match self
                    .slack_client
                    .chat_post_message(
                        &auth_token,
                        target_channel_or_user,
                        fallback_text,
                        &built,
                        None,
                    )
                    .outside()
                    .await
                {
                    Ok(res) => {
                        *kept_dm_target = Some((
                            res.channel.clone(),
                            res.ts.clone(),
                            workspace_project_id,
                            None,
                        ));
                        Ok((
                            Some(res.ts.clone()),
                            format!("Slack message sent ({}).", res.ts),
                        ))
                    }
                    Err(e) => {
                        delivery.set_failure_reason(slack_failure_reason(&e));
                        Err(e.to_string())
                    }
                }
            }
            None => Err("Slack workspace token is not configured.".to_string()),
        }
    }

    async fn dispatch_teams_dm(
        &self,
        project_id: Uuid,
        payload: &WorkspaceDmPayload<'_>,
        about: &NotificationAbout,
        kept_dm_target: &mut Option<(String, String, Option<String>, Option<String>)>,
    ) -> Result<(Option<String>, String), String> {
        let WorkspaceDmPayload {
            target_channel_or_user,
            title,
            markdown_message,
            dm_blocks,
            ..
        } = *payload;
        let token_row: Option<(String, Value, Option<String>)> = sqlx::query_as(
            r#"SELECT "authToken", "miscData", "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some((raw_token, misc, workspace_project_id)) = token_row else {
            return Err("Microsoft Teams workspace token is not configured.".to_string());
        };
        let service_url = misc.get("serviceUrl").and_then(Value::as_str);
        let tenant_id = misc
            .get("tenantId")
            .or_else(|| misc.get("microsoftTeamsTenantId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // The server's app, by the names its settings give it.
        let app_id = self
            .env
            .get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_ID")
            .or_else(|| {
                misc.get("botId")
                    .or_else(|| misc.get("appId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let app_secret = self.env.get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_SECRET");

        // Fetch a real Bot Framework access token when app credentials + tenantId
        // are configured (Node `MicrosoftTeams.getBotAccessToken`), falling back
        // to decrypted `authToken` for direct-token / mock test setups.
        let bot_token = match (tenant_id, app_id.as_deref(), app_secret.as_deref()) {
            (Some(tid), Some(cid), Some(csec)) => self
                .teams_client
                .get_bot_access_token(tid, cid, csec)
                .outside()
                .await
                .map_err(|e| e.to_string())?,
            _ => self
                .decrypt_secret(Some(raw_token))
                .ok_or_else(|| "Microsoft Teams bot credentials are not configured.".to_string())?,
        };

        // Check for a captured personal chat conversationId on the user's
        // WorkspaceUserAuthToken first; otherwise open one with createConversation.
        let captured_conv_id: Option<String> = if let Some(uid) = about.user_id {
            sqlx::query_scalar::<_, Option<Value>>(
                r#"SELECT "miscData" FROM "WorkspaceUserAuthToken"
                   WHERE "projectId" = $1
                     AND "userId" = $2
                     AND "workspaceType" = 'MicrosoftTeams'
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT 1"#,
            )
            .bind(project_id)
            .bind(uid)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .and_then(|um| {
                um.get("personalConversationId")
                    .or_else(|| um.get("conversationId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        } else {
            None
        };

        let conv_id = if let Some(conv) = captured_conv_id {
            conv
        } else if let (Some(tid), Some(bid)) = (tenant_id, app_id.as_deref()) {
            let bot_member_id = if bid.starts_with("28:") {
                bid.to_owned()
            } else {
                format!("28:{bid}")
            };
            self.teams_client
                .create_personal_conversation(
                    service_url,
                    &bot_token,
                    &bot_member_id,
                    target_channel_or_user,
                    tid,
                )
                .outside()
                .await
                .map_err(|e| e.to_string())?
        } else {
            target_channel_or_user.to_owned()
        };

        match dm_blocks {
            Some(custom) => {
                let resolved_url = self
                    .teams_client
                    .service_url_of(service_url)
                    .map_err(|e| e.to_string())?;
                let activity_id = self
                    .teams_client
                    .send_card(
                        &resolved_url,
                        &conv_id,
                        &bot_token,
                        &custom.teams_card,
                        Some(&custom.notification_text),
                    )
                    .outside()
                    .await
                    .map_err(|e| e.to_string())?;
                *kept_dm_target = Some((
                    conv_id,
                    activity_id.clone(),
                    workspace_project_id,
                    Some(resolved_url),
                ));
                Ok((
                    Some(activity_id.clone()),
                    format!("Microsoft Teams message sent ({activity_id})."),
                ))
            }
            None => self
                .teams_client
                .send_proactive_card(
                    service_url,
                    &conv_id,
                    &bot_token,
                    title,
                    markdown_message,
                    &[],
                )
                .outside()
                .await
                .map(|res| {
                    (
                        Some(res.activity_id.clone()),
                        format!("Microsoft Teams message sent ({}).", res.activity_id),
                    )
                })
                .map_err(|e| e.to_string()),
        }
    }

    async fn dispatch_mattermost_dm(
        &self,
        project_id: Uuid,
        target_channel_or_user: &str,
        markdown_message: &str,
    ) -> Result<(Option<String>, String), String> {
        let token_row: Option<(String, Value)> = sqlx::query_as(
            r#"SELECT "authToken", "miscData" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost'
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some((raw_token, misc)) = token_row else {
            return Err("Mattermost workspace token is not configured.".to_string());
        };
        // Node's MattermostConnection stores `{serverUrl, accessToken, teamId, botUserId}`
        // as JSON inside `authToken`; fall back to plain token + `miscData` if not JSON.
        let decrypted = self.decrypt_secret(Some(raw_token));
        let parsed_conn = decrypted
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s.trim()).ok())
            .filter(|v| v.is_object());

        let access_token = parsed_conn
            .as_ref()
            .and_then(|c| c.get("accessToken").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(decrypted);
        let server_url = parsed_conn
            .as_ref()
            .and_then(|c| c.get("serverUrl").and_then(Value::as_str))
            .or_else(|| {
                misc.get("serverUrl")
                    .or_else(|| misc.get("mattermostServerUrl"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut bot_user_id = parsed_conn
            .as_ref()
            .and_then(|c| c.get("botUserId").and_then(Value::as_str))
            .or_else(|| misc.get("botUserId").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let (Some(token), Some(base_url)) = (access_token, server_url) else {
            return Err("Mattermost workspace token or serverUrl is incomplete.".to_string());
        };
        let base = base_url.trim_end_matches('/');
        // The server's address is checked once, and every request of
        // the send goes to the address checked.
        let http_client = self
            .pinned_client_for(base)
            .await
            .map_err(|err| format!("Mattermost server URL refused: {err}"))?;
        // Resolve botUserId via `/api/v4/users/me` if not stored.
        if bot_user_id.is_none() {
            if let Ok(resp) = http_client
                .get(format!("{base}/api/v4/users/me"))
                .bearer_auth(&token)
                .send()
                .outside()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(me) = resp.json::<Value>().outside().await {
                        bot_user_id = me.get("id").and_then(Value::as_str).map(str::to_owned);
                    }
                }
            }
        }

        // Open a direct message channel `[botUserId, targetUserId]`
        // via `POST /api/v4/channels/direct` (#14450 Finding 3).
        let channel_id = if let Some(ref bot_uid) = bot_user_id {
            match http_client
                .post(format!("{base}/api/v4/channels/direct"))
                .bearer_auth(&token)
                .json(&json!([bot_uid, target_channel_or_user]))
                .send()
                .outside()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let body: Value = resp.json().outside().await.unwrap_or_else(|_| json!({}));
                    body.get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            "Mattermost direct channel response missing id.".to_string()
                        })?
                }
                Ok(resp) => {
                    return Err(format!(
                        "Mattermost direct channel API returned HTTP {}",
                        resp.status()
                    ))
                }
                Err(err) => return Err(err.to_string()),
            }
        } else {
            target_channel_or_user.to_owned()
        };

        let post_url = format!("{base}/api/v4/posts");
        match http_client
            .post(&post_url)
            .bearer_auth(&token)
            .json(&json!({
                "channel_id": channel_id,
                "message": markdown_message,
            }))
            .send()
            .outside()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().outside().await.unwrap_or_else(|_| json!({}));
                let pid = body.get("id").and_then(Value::as_str).map(str::to_owned);
                Ok((pid, "Mattermost message sent.".to_string()))
            }
            Ok(resp) => Err(format!("Mattermost API returned HTTP {}", resp.status())),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn record_kept_live_dm(
        &self,
        project_id: Uuid,
        workspace_type: &str,
        custom: &WorkspaceDirectMessageBlocks,
        (channel_id, message_id, workspace_project_id, svc_url): (
            String,
            String,
            Option<String>,
            Option<String>,
        ),
        about: &NotificationAbout,
    ) {
        let (Some(message_key), Some(content_hash)) = (
            custom.live_message_key.as_deref(),
            custom.content_hash.as_deref(),
        ) else {
            return;
        };
        if channel_id.is_empty()
            || message_id.is_empty()
            || channel_id.len() > 500
            || message_id.len() > 500
        {
            return;
        }
        let mut data = Map::new();
        data.insert("language".to_owned(), Value::String("en".to_owned()));
        if let Some(uid) = about.user_id {
            data.insert(
                "directMessageUserId".to_owned(),
                Value::String(uid.to_string()),
            );
        }
        if let Some(wpid) = workspace_project_id.filter(|s| !s.is_empty()) {
            data.insert("workspaceProjectId".to_owned(), Value::String(wpid));
        }
        if let Some(svc) = svc_url.filter(|s| !s.is_empty()) {
            data.insert("serviceUrl".to_owned(), Value::String(svc));
        }
        let destination_type = if workspace_type == "MicrosoftTeams" {
            "Chat"
        } else {
            "Channel"
        };
        if let Err(error) = sqlx::query(
            r#"INSERT INTO "WorkspaceLiveMessage"
                   ("_id", "projectId", "workspaceType", "messageKey",
                    "destinationType", "channelId", "channelName", "teamId",
                    "messageId", "contentHash", "messageData",
                    "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, '', NULL, $7, $8, $9, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(workspace_type)
        .bind(message_key)
        .bind(destination_type)
        .bind(&channel_id)
        .bind(&message_id)
        .bind(content_hash)
        .bind(Value::Object(data))
        .execute(&self.pool)
        .await
        {
            tracing::error!(
                %project_id,
                workspace_type,
                message_key,
                error = %error,
                "A playbook step's approval DM was sent, but OneUptime could not keep it in WorkspaceLiveMessage."
            );
        }
    }
}
