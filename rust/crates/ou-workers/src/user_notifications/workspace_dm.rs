//! Workspace direct message delivery (Slack, Microsoft Teams, Mattermost) and live-message tracking.

use ou_db_pg::announce_insert;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch};
use ou_notifications::email_log::clip_text;
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
use super::*;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_i18n::DEFAULT_LANGUAGE;
use ou_markdown::FeedMarkdown;
use ou_notifications::notification_line;
use ou_notifications::slack::{
    build_slack_blocks, slack_failure_reason, BuiltSlackBlocks, SlackBlockInput, SlackError,
};
use ou_notifications::teams::TeamsError;
use ou_notifications::tries::{NotDone, WayOut};
use ou_notifications::webhook_target::RefusedTarget;
use ou_notifications::workspace_bot_posts::{cannot_post_as_bot_reason, CheckedMattermostServer};
use ou_notifications::workspace_connection::ProjectAuth;
use ou_notifications::workspace_refusal::{
    account_not_connected_line, describe_slack_error, describe_teams_error, microsoft_teams_family,
    project_not_connected_line, slack_family, with_detail, workspace_display_name,
    MICROSOFT_TEAMS_REFUSALS,
};
use ou_runtime::job_places::WaitsOutside;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// Why Microsoft Teams takes no message for somebody who has not added the OneUptime app: the
/// bot is then not part of a chat with them (`sendDirectMessageToUserAsBot`).
const TEAMS_APP_NOT_ADDED: &str = "The OneUptime app is not installed for this Microsoft Teams user. Ask them to add the OneUptime app in Microsoft Teams (personal scope) so the bot can message them directly.";

/// A direct message that was not sent for `error`: `why` is what a person reads of it.
fn not_sent_to_teams(error: &TeamsError, why: String) -> NotSent {
    NotSent {
        why,
        another_try: error.another_try(),
    }
}

/// What a person reads of a direct message Slack did not take, worded as for a post in a channel.
/// Slack calls somebody it does not know a channel it did not find.
fn slack_refusal(error: &SlackError) -> String {
    let unknown_person = match error {
        SlackError::Api { code, .. } if code.trim() == "channel_not_found" => {
            slack_family("user_not_found")
        }
        _ => None,
    };
    match unknown_person {
        Some(family) => with_detail(family.reason, WorkspaceType::Slack, "channel_not_found"),
        None => describe_slack_error(error),
    }
}

/// What a person reads of a direct message Microsoft Teams did not take, worded as for a post in
/// a channel, and without the bot's token when Microsoft says it back.
fn teams_refusal(error: &TeamsError, bot_token: &str) -> String {
    if let TeamsError::Api {
        status_code,
        code,
        message,
    } = error
    {
        let code = code.as_deref().unwrap_or_default();
        let family = microsoft_teams_family(Some(*status_code), code, message);
        if family == MICROSOFT_TEAMS_REFUSALS.first() {
            return TEAMS_APP_NOT_ADDED.to_owned();
        }
    }
    describe_teams_error(error).replace(bot_token, "[REDACTED]")
}

/// Where Microsoft Teams takes an organization's messages: at the address it gave OneUptime, else
/// at the cloud's own, also when the one stored is not Microsoft's
/// (`MicrosoftTeamsServiceUrl.firstTrustedOrDefault`).
pub(super) fn trusted_service_url(
    teams: &MicrosoftTeamsClient,
    stored: Option<&str>,
) -> Result<String, TeamsError> {
    teams
        .service_url_of(stored)
        .or_else(|_| teams.service_url_of(None))
}

/// The id of what Mattermost answered with.
fn id_in(answer: &Value) -> Option<String> {
    let id = answer.get("id").and_then(Value::as_str)?.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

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

    /// [`Self::send_workspace_dm`], sending the message `dm_blocks` holds for the workspace (such
    /// as one with approval buttons), and keeping where it landed in `"WorkspaceLiveMessage"` when
    /// `dm_blocks.live_message_key` is set so later refreshes edit it in place.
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
        self.tell_page(about, &outcome).await;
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
            let refused = NotSent::for_good("Project ID is required for workspace messages.");
            return ChannelDeliveryOutcome::unsent("Error", refused);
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

        let workspace = WorkspaceType::from_value(workspace_type);
        let name = workspace.map_or(workspace_type, |known| workspace_display_name(known));
        let send_res: Result<Option<String>, NotSent> = match workspace_type {
            _ if blocked.is_some() => Err(NotSent::for_good(blocked.unwrap_or_default())),
            _ if target_channel_or_user.trim().is_empty() => {
                Err(NotSent::for_good(account_not_connected_line(name)))
            }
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
                self.dispatch_mattermost_dm(project_id, payload, &mut kept_dm_target)
                    .await
            }
            other => Err(NotSent::for_good(format!(
                "Direct messages are not supported for workspace type {other}."
            ))),
        };

        let sent = send_res.is_ok();
        let log_status = if sent { "Success" } else { "Error" };
        let (thread_id, status_message, another_try) = match send_res {
            Ok(tid) => (tid, sent_on_line(name), AnotherTry::Never),
            Err(NotSent { why, another_try }) => {
                (None, clip_text(&why, MAX_STATUS_MSG_LEN), another_try)
            }
        };

        // A sent message with buttons is kept, so that every copy can be edited in place once
        // someone decides (`WorkspaceSecurityPlaybookApprovalMessages.keepDirectMessage`).
        if sent {
            if let (Some(custom), Some(target)) = (dm_blocks, kept_dm_target) {
                self.record_kept_live_dm(project_id, workspace_type, custom, target, about)
                    .await;
            }
        }

        // The project's log is of messages to channels too.
        let log_message = if sent {
            format!("Direct message sent on {name}.")
        } else {
            status_message.clone()
        };
        let log_id = Uuid::new_v4();
        let written = sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "workspaceType", "actionType", "channelId", "threadId",
                   "message", "status", "statusMessage",
                   "incidentId", "alertId", "alertEpisodeId", "incidentEpisodeId",
                   "monitorId", "scheduledMaintenanceId", "statusPageId",
                   "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, 'SendMessage', $4, $5,
                   $6, $7, $8,
                   $9, $10, $11, $12,
                   $13, $14, $15,
                   $16, $17, $18,
                   $19, $20, $21, 'System'
               )"#,
        )
        .bind(log_id)
        .bind(project_id)
        .bind(workspace_type)
        .bind(clip_text(target_channel_or_user, 500))
        .bind(thread_id.as_deref())
        .bind(logged_text(markdown_message, about))
        .bind(log_status)
        .bind(log_message)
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
        if written.is_ok() {
            announce_insert("WorkspaceNotificationLog", &[log_id]).await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id: thread_id,
            cost_cents: 0,
            another_try,
        }
    }

    /// The project's connection to a workspace, its token decrypted. `Err` is the line the
    /// person's on-call log shows.
    async fn project_connection(
        &self,
        project_id: Uuid,
        workspace: WorkspaceType,
    ) -> Result<ProjectAuth, NotSent> {
        let name = workspace_display_name(workspace);
        let row: Option<(String, String, Value)> = sqlx::query_as(
            r#"SELECT "authToken", "workspaceProjectId", "miscData" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(workspace.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| {
            tracing::error!(%project_id, %error, "Could not read a project's connection to {name}.");
            NotSent::for_now(format!("OneUptime could not read this project's connection to {name}."))
        })?;
        row.and_then(|(auth_token, workspace_project_id, misc_data)| {
            Some(ProjectAuth {
                id: None,
                is_broken: false,
                workspace_project_id,
                auth_token: self.decrypt_secret(Some(auth_token))?,
                auth_token_expires_at: None,
                misc_data,
            })
        })
        .ok_or_else(|| NotSent::for_good(project_not_connected_line(name)))
    }

    async fn dispatch_slack_dm(
        &self,
        project_id: Uuid,
        target_channel_or_user: &str,
        markdown_message: &str,
        dm_blocks: Option<&WorkspaceDirectMessageBlocks>,
        delivery: &mut DeliveryDispatch,
        kept_dm_target: &mut Option<(String, String, Option<String>, Option<String>)>,
    ) -> Result<Option<String>, NotSent> {
        let auth = self
            .project_connection(project_id, WorkspaceType::Slack)
            .await?;
        let empty_uploads = HashMap::new();
        let (notification_text, built) = match dm_blocks {
            Some(custom) => (
                custom.notification_text.clone(),
                BuiltSlackBlocks {
                    blocks: custom.slack_blocks.clone(),
                    blocks_without_images: custom.slack_blocks.clone(),
                },
            ),
            None => (
                notification_line(markdown_message),
                build_slack_blocks(
                    &[SlackBlockInput::Markdown(markdown_message.to_string())],
                    &empty_uploads,
                    false,
                ),
            ),
        };
        let sent = self
            .slack_client
            .chat_post_message(
                &auth.auth_token,
                target_channel_or_user,
                &notification_text,
                &built,
                None,
            )
            .outside()
            .await;
        match sent {
            Ok(res) => {
                *kept_dm_target = Some((
                    res.channel.clone(),
                    res.ts.clone(),
                    Some(auth.workspace_project_id),
                    None,
                ));
                Ok(Some(res.ts))
            }
            Err(error) => {
                delivery.set_failure_reason(slack_failure_reason(&error));
                Err(NotSent {
                    why: slack_refusal(&error),
                    another_try: error.another_try(),
                })
            }
        }
    }

    async fn dispatch_teams_dm(
        &self,
        project_id: Uuid,
        payload: &WorkspaceDmPayload<'_>,
        about: &NotificationAbout,
        kept_dm_target: &mut Option<(String, String, Option<String>, Option<String>)>,
    ) -> Result<Option<String>, NotSent> {
        let WorkspaceDmPayload {
            target_channel_or_user,
            title,
            markdown_message,
            dm_blocks,
            ..
        } = *payload;
        let auth = self
            .project_connection(project_id, WorkspaceType::MicrosoftTeams)
            .await?;
        let misc = &auth.misc_data;
        let stored_url = misc.get("serviceUrl").and_then(Value::as_str);
        let service_url = trusted_service_url(&self.teams_client, stored_url)
            .map_err(|error| not_sent_to_teams(&error, describe_teams_error(&error)))?;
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
                .map_err(|error| not_sent_to_teams(&error, describe_teams_error(&error)))?,
            _ => auth.auth_token.clone(),
        };
        let refused =
            |error: TeamsError| not_sent_to_teams(&error, teams_refusal(&error, &bot_token));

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
            .map_err(|error| {
                tracing::error!(%project_id, %error, "Could not read somebody's connection to Microsoft Teams.");
                NotSent::for_now(
                    "OneUptime could not read this person's connection to Microsoft Teams.",
                )
            })?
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
                    Some(&service_url),
                    &bot_token,
                    &bot_member_id,
                    target_channel_or_user,
                    tid,
                )
                .outside()
                .await
                .map_err(refused)?
        } else {
            target_channel_or_user.to_owned()
        };

        match dm_blocks {
            Some(custom) => {
                let activity_id = self
                    .teams_client
                    .send_card(
                        &service_url,
                        &conv_id,
                        &bot_token,
                        &custom.teams_card,
                        Some(&custom.notification_text),
                    )
                    .outside()
                    .await
                    .map_err(refused)?;
                *kept_dm_target = Some((
                    conv_id,
                    activity_id.clone(),
                    Some(auth.workspace_project_id),
                    Some(service_url),
                ));
                Ok(Some(activity_id))
            }
            None => self
                .teams_client
                .send_proactive_card(
                    Some(&service_url),
                    &conv_id,
                    &bot_token,
                    // The card draws its title as Markdown too.
                    FeedMarkdown::builder().text(title).build().as_str(),
                    markdown_message,
                    &[],
                )
                .outside()
                .await
                .map(|res| Some(res.activity_id))
                .map_err(refused),
        }
    }

    /// The addresses of the server at `url`, which the outbound policy lets OneUptime call: every
    /// request of a message goes to these, wherever the server's name leads meanwhile.
    pub(super) async fn checked_addresses(&self, url: &str) -> Result<Vec<IpAddr>, RefusedTarget> {
        let look_up = || async {
            let checked = allowed_webhook_target(
                &self.webhook_ssrf_policy,
                self.host_resolver.as_ref(),
                MATTERMOST_SERVER_ADDRESS,
                url,
            );
            let (_, addresses) = checked.outside().await.map_err(NotDone::from)?;
            Ok(addresses)
        };
        let looked_up = WayOut::OwnChatRequest.tries().run(look_up).await;
        looked_up.map_err(|not_done| not_done.error)
    }

    async fn dispatch_mattermost_dm(
        &self,
        project_id: Uuid,
        payload: &WorkspaceDmPayload<'_>,
        kept_dm_target: &mut Option<(String, String, Option<String>, Option<String>)>,
    ) -> Result<Option<String>, NotSent> {
        let WorkspaceDmPayload {
            target_channel_or_user,
            markdown_message,
            dm_blocks,
            ..
        } = *payload;
        let with_buttons = dm_blocks.and_then(|blocks| blocks.mattermost.as_ref());
        let auth = self
            .project_connection(project_id, WorkspaceType::Mattermost)
            .await?;
        let (url, token, team) = auth
            .mattermost_credentials()
            .ok_or_else(|| cannot_post_as_bot_reason(WorkspaceType::Mattermost, true))
            .map_err(NotSent::for_good)?;
        let addresses = self.checked_addresses(&url).await?;
        let server = CheckedMattermostServer {
            url,
            token,
            addresses,
        };
        let policy = &self.webhook_ssrf_policy;
        let not_readable = |what: &str| {
            NotSent::for_now(format!(
                "Mattermost answered with a {what} OneUptime could not read."
            ))
        };
        let bot = match auth.connection_value("botUserId") {
            Some(bot) => bot,
            None => {
                let me = server.call(policy, Method::GET, "/api/v4/users/me", None);
                id_in(&me.outside().await?).ok_or_else(|| not_readable("bot account"))?
            }
        };
        let members = json!([bot, target_channel_or_user]);
        let direct = server.call(
            policy,
            Method::POST,
            "/api/v4/channels/direct",
            Some(&members),
        );
        let channel = id_in(&direct.outside().await?)
            .ok_or_else(|| not_readable("direct message channel"))?;
        let post = match with_buttons {
            Some(message) => message.post_in(&channel, team.as_deref().unwrap_or_default()),
            None => json!({ "channel_id": channel, "message": markdown_message }),
        };
        let posted = server.call(policy, Method::POST, "/api/v4/posts", Some(&post));
        let post_id = id_in(&posted.outside().await?);
        if let (Some(_), Some(post_id)) = (with_buttons, &post_id) {
            *kept_dm_target = Some((
                channel,
                post_id.clone(),
                Some(auth.workspace_project_id),
                None,
            ));
        }
        Ok(post_id)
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
        let language = custom.language.as_deref().unwrap_or(DEFAULT_LANGUAGE);
        data.insert("language".to_owned(), Value::String(language.to_owned()));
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
                    "createdAt", "updatedAt", "version", "createdByActorType")
               VALUES ($1, $2, $3, $4, $5, $6, '', NULL, $7, $8, $9, NOW(), NOW(), 1, 'System')"#,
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
