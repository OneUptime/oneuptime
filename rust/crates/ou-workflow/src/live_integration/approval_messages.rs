//! The messages about a workflow's request for approval in Slack, Microsoft Teams, Mattermost and
//! by email: sent when a step asks (`WorkflowApprovalNotifier.ts`,
//! `UnifiedApprovalCardBuilder.ts`), and in the chats drawn again once the request stands
//! elsewhere, as it does after a decision or when its time ran out.

use std::collections::BTreeMap;

use async_trait::async_trait;
use http::Method;
use ou_config::EnvSource;
use ou_crypto::is_encryption_secret_insecure;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::email::EmailMessage;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::teams::MicrosoftTeamsClient;
use ou_notifications::tries::{asked_wait, Failure, NotDone, WayOut};
use ou_notifications::workflow_approval::people_of;
use ou_notifications::workspace_bot_posts::{
    answer_or_refusal, json_answer, MattermostBot, MattermostChannel, ServerError,
};
use ou_notifications::workspace_refusal::{channel_not_found_reason, describe_slack_error};
use serde_json::{json, Map, Value};

use super::{
    fit_text_to_length, optional_str, required_str, LiveIntegrationBackend,
    MATTERMOST_MAX_MESSAGE_CHARS, TRUNCATED_TEXT_NOTE,
};
use crate::approval::{ApprovalMessage, ApprovalStatus};
use crate::approval_cards::{
    build_approval_email_body, build_mattermost_approval_card, build_slack_approval_card,
    build_teams_approval_card, parse_mattermost_credentials, MattermostPlace,
    WorkflowApprovalCardInput,
};
use crate::slack_channel::SlackMessage;
use crate::types::WorkflowError;

const SLACK_NOT_CONNECTED: &str = "Slack is not connected for this project.";

impl LiveIntegrationBackend {
    /// Sends the message that asks for a decision to one of the places its step names, and says
    /// where it went, so that it can be drawn again.
    pub(super) async fn send_approval_message(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let kind = required_str(args, &["kind"])?.to_ascii_lowercase();
        let target = required_str(args, &["channel"])?;
        let input = self.approval_card_input(project_id, args).await;
        let (channel, message) = match kind.as_str() {
            "slack" => self.ask_in_slack(project_id, &target, &input).await?,
            "teams" => self.ask_in_teams(project_id, &target, &input).await?,
            "mattermost" => self.ask_in_mattermost(project_id, &target, &input).await?,
            "email" => {
                self.ask_by_email(project_id, &target, &input).await?;
                (target, None)
            }
            other => {
                return Err(WorkflowError::BadData(format!(
                    "Unsupported workflow approval notification channel kind: \"{other}\"."
                )))
            }
        };
        let mut sent = json!({ "delivered": true, "channel": channel, "kind": kind });
        if let Some(message) = message {
            sent["message"] = json!(message);
        }
        Ok(sent)
    }

    /// Draws each message in a chat that asked for a decision as the request in `args` stands. One
    /// that cannot be drawn, as it was deleted or the chat is no longer connected, is logged and
    /// keeps none of the others back.
    pub(super) async fn redraw_approval_messages(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let messages = args.get("messages").cloned().unwrap_or_else(|| json!([]));
        let messages: Vec<ApprovalMessage> = serde_json::from_value(messages)
            .map_err(|error| WorkflowError::Internal(error.to_string()))?;
        let input = self.approval_card_input(project_id, args).await;
        for message in &messages {
            let drawn = match message.kind.as_str() {
                "slack" => self.redraw_in_slack(project_id, message, &input).await,
                "teams" => self.redraw_in_teams(project_id, message, &input).await,
                "mattermost" => self.redraw_in_mattermost(project_id, message, &input).await,
                _ => continue,
            };
            if let Err(error) = drawn {
                tracing::warn!(
                    %error,
                    kind = %message.kind,
                    channel = %message.channel,
                    approval_id = %input.approval_id,
                    "A message that asked for a workflow's approval does not say how it stands."
                );
            }
        }
        Ok(json!({}))
    }

    /// What the messages about a request show: `args` name it as [`ApprovalRecord`] does, those of
    /// a new one without where it stands.
    ///
    /// [`ApprovalRecord`]: crate::approval::ApprovalRecord
    async fn approval_card_input(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> WorkflowApprovalCardInput {
        let text = |key: &str| optional_str(args, &[key]);
        let count = |key: &str| args.get(key).and_then(Value::as_u64);
        let status = args.get("status").cloned();
        let status = status.and_then(|status| serde_json::from_value(status).ok());
        let status = status.unwrap_or(ApprovalStatus::Pending);
        WorkflowApprovalCardInput {
            project_id: project_id.to_owned(),
            approval_id: text("approvalId").unwrap_or_default(),
            title: text("title").unwrap_or_else(|| "Workflow Approval".to_owned()),
            summary: text("summary").unwrap_or_default(),
            risk_level: text("riskLevel").unwrap_or_else(|| "Medium".to_owned()),
            status,
            received_approvals: count("receivedApprovals").unwrap_or(0),
            required_approvals: count("requiredApprovals").unwrap_or(1),
            decided_by: self.who_decided(status, args).await,
            expires_at: text("expiresAt").unwrap_or_default(),
            plan_fingerprint: text("planFingerprint").unwrap_or_default(),
            action_preview: text("actionPreview").unwrap_or_default(),
            deep_link_path: text("deepLinkPath"),
            dashboard_base_url: self.dashboard_base_url.clone(),
            signing_key: self.approval_signing_key().await,
        }
    }

    /// Who approved a request so far, or who dismissed it, as [`people_of`] names them.
    async fn who_decided(&self, status: ApprovalStatus, args: &Map<String, Value>) -> String {
        let ids: Vec<String> = if status == ApprovalStatus::Dismissed {
            optional_str(args, &["decidedByUserId"])
                .into_iter()
                .collect()
        } else {
            let approvers = args.get("approverUserIds").and_then(Value::as_array);
            let approvers = approvers.into_iter().flatten().filter_map(Value::as_str);
            approvers.map(str::to_owned).collect()
        };
        match &self.pg_pool {
            Some(pool) => people_of(pool, &ids).await,
            None => String::new(),
        }
    }

    /// The key that the buttons are signed with, which is the installation's own.
    async fn approval_signing_key(&self) -> String {
        if let Some(key) = &self.token_signing_key {
            return key.clone();
        }
        let env = EnvSource::from_process_env().unwrap_or_default();
        let enc = self
            .encryption_secret
            .clone()
            .or_else(|| env.encryption_secret());
        if let Some(sec) = enc
            .as_deref()
            .filter(|s| !is_encryption_secret_insecure(Some(s)))
        {
            return sec.to_owned();
        }
        if let Some(pool) = &self.pg_pool {
            let stored: Option<String> = sqlx::query_scalar(
                "SELECT \"signingKey\" FROM \"InstanceTokenSigningKey\" \
                 WHERE \"_id\" = '00000000-0000-0000-0000-000000000000'::uuid LIMIT 1",
            )
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            if let Some(key) = stored
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            {
                return key;
            }
        }
        enc.unwrap_or_else(|| env.encryption_secret_or_default())
    }

    async fn ask_in_slack(
        &self,
        project_id: &str,
        target: &str,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(String, Option<ApprovalMessage>), WorkflowError> {
        let card = build_slack_approval_card(input);
        let message = SlackMessage::Blocks(&card.blocks, &card.text);
        let posted = self
            .post_in_connected_slack(project_id, SLACK_NOT_CONNECTED, target, &message)
            .await?;
        let message = message_at("slack", &posted.channel, &posted.ts);
        Ok((posted.channel, message))
    }

    async fn redraw_in_slack(
        &self,
        project_id: &str,
        message: &ApprovalMessage,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(), WorkflowError> {
        let (slack, auth) = self
            .connected_slack(project_id, SLACK_NOT_CONNECTED)
            .await?;
        let card = build_slack_approval_card(input);
        let (channel, ts) = (&message.channel, &message.message_id);
        slack
            .chat_update(&auth.auth_token, channel, ts, &card.text, &card.blocks)
            .await
            .map_err(|error| WorkflowError::ServiceUnavailable(describe_slack_error(&error)))?;
        Ok(())
    }

    async fn ask_in_teams(
        &self,
        project_id: &str,
        target: &str,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(String, Option<ApprovalMessage>), WorkflowError> {
        let (teams, conversation, service_url, token) = self
            .resolve_connected_teams_target(project_id, target, None)
            .await?;
        let service_url = teams_service_url(teams, service_url.as_deref())?;
        let card = build_teams_approval_card(input);
        let summary = card.get("fallbackText").and_then(Value::as_str);
        let activity_id = teams
            .send_card(&service_url, &conversation, &token, &card, summary)
            .await
            .map_err(|error| {
                WorkflowError::ServiceUnavailable(format!("Microsoft Teams API failed: {error}"))
            })?;
        let message = message_at("teams", &conversation, &activity_id);
        Ok((conversation, message))
    }

    async fn redraw_in_teams(
        &self,
        project_id: &str,
        message: &ApprovalMessage,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(), WorkflowError> {
        let (teams, conversation, service_url, token) = self
            .resolve_connected_teams_target(project_id, &message.channel, None)
            .await?;
        let service_url = teams_service_url(teams, service_url.as_deref())?;
        // A channel keeps each message with its replies in a conversation of its own.
        let is_channel = [".tacv2", ".skype"]
            .iter()
            .any(|channel| conversation.ends_with(channel));
        let conversation = if is_channel {
            format!("{conversation};messageid={}", message.message_id)
        } else {
            conversation
        };
        let card = build_teams_approval_card(input);
        let summary = card.get("fallbackText").and_then(Value::as_str);
        let id = &message.message_id;
        teams
            .update_card(&service_url, &conversation, id, &token, &card, summary)
            .await
            .map_err(|error| {
                WorkflowError::ServiceUnavailable(format!("Microsoft Teams API failed: {error}"))
            })
    }

    /// The Mattermost server the project is connected to.
    async fn connected_mattermost(
        &self,
        project_id: &str,
    ) -> Result<ConnectedMattermost<'_>, WorkflowError> {
        let auth_record = match &self.workspace_auth {
            Some(loader) => loader.load_auth_record(project_id, "Mattermost").await?,
            None => None,
        };
        let Some(auth) = auth_record else {
            return Err(WorkflowError::BadData(
                "Mattermost is not connected for this project.".to_owned(),
            ));
        };
        let Some((server_url, access_token, team_id)) =
            parse_mattermost_credentials(&auth.auth_token, auth.misc_data.as_ref())
        else {
            return Err(WorkflowError::BadData(
                "Mattermost connection credentials are incomplete.".to_owned(),
            ));
        };
        Ok(ConnectedMattermost {
            backend: self,
            server_url: server_url.trim_end_matches('/').to_owned(),
            access_token,
            team_id,
        })
    }

    async fn ask_in_mattermost(
        &self,
        project_id: &str,
        target: &str,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(String, Option<ApprovalMessage>), WorkflowError> {
        let bot = self.connected_mattermost(project_id).await?;
        let typed = target.trim();
        if typed.trim_start_matches(['#', '~']).trim().is_empty() {
            return Err(WorkflowError::BadData(
                "Mattermost channel cannot be empty.".to_owned(),
            ));
        }
        let not_posted = |refusal: ServerError| WorkflowError::ServiceUnavailable(refusal.message);
        let channel = MattermostChannel::find(&bot, typed, bot.team_id.as_deref())
            .await
            .map_err(not_posted)?
            .ok_or_else(|| {
                let reason = channel_not_found_reason(WorkspaceType::Mattermost, typed);
                WorkflowError::BadData(reason)
            })?;
        let mut message = ApprovalMessage {
            kind: "mattermost".to_owned(),
            channel: channel.id().to_owned(),
            message_id: String::new(),
            team_id: channel
                .team_id()
                .map(str::to_owned)
                .or_else(|| bot.team_id.clone()),
            is_direct: channel.is_direct(),
        };
        let post = mattermost_post(input, &message);
        let posted = channel.post(&bot, &post).await.map_err(not_posted)?;
        let channel = message.channel.clone();
        let message = posted.map(|message_id| {
            message.message_id = message_id;
            message
        });
        Ok((channel, message))
    }

    async fn redraw_in_mattermost(
        &self,
        project_id: &str,
        message: &ApprovalMessage,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(), WorkflowError> {
        let bot = self.connected_mattermost(project_id).await?;
        let path = format!("/api/v4/posts/{}/patch", message.message_id);
        let post = mattermost_post(input, message);
        bot.call(Method::PUT, &path, Some(&post))
            .await
            .map_err(|refusal| WorkflowError::ServiceUnavailable(refusal.message))?;
        Ok(())
    }

    async fn ask_by_email(
        &self,
        project_id: &str,
        to: &str,
        input: &WorkflowApprovalCardInput,
    ) -> Result<(), WorkflowError> {
        let body_text = build_approval_email_body(input);
        let subject = format!("[{} Risk Approval] {}", input.risk_level, input.title);
        if let Some(mail_service) = &self.mail_service {
            let mut vars = Map::new();
            vars.insert("subject".to_owned(), Value::String(subject.clone()));
            vars.insert("message".to_owned(), Value::String(body_text));
            let outgoing = OutgoingEmail {
                to_email: to.to_owned(),
                envelope: EmailEnvelope {
                    subject,
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_owned()),
                    vars,
                    body: None,
                    language: None,
                },
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            };
            let options = EmailSendOptions {
                project_id: Some(project_id.to_owned()),
                ..EmailSendOptions::default()
            };
            mail_service
                .send(&outgoing, &options)
                .await
                .map_err(|err| WorkflowError::ServiceUnavailable(err.to_string()))?;
            return Ok(());
        }
        let Some(transport) = &self.mail_transport else {
            return Err(WorkflowError::ServiceUnavailable(
                "Approval email delivery is not configured on this server.".to_owned(),
            ));
        };
        let message = EmailMessage {
            to: to.to_owned(),
            cc: Vec::new(),
            from_email: "noreply@oneuptime.com".to_owned(),
            from_name: Some("OneUptime".to_owned()),
            reply_to: None,
            subject,
            html: body_text.clone(),
            text: Some(body_text),
            inline_images: Vec::new(),
            attachments: Vec::new(),
            headers: BTreeMap::new(),
            idempotency_key: None,
        };
        transport
            .send_mail(&message)
            .await
            .map_err(|err| WorkflowError::ServiceUnavailable(err.to_string()))?;
        Ok(())
    }
}

/// Where a message in Slack or Microsoft Teams is, when the chat said its id.
fn message_at(kind: &str, channel: &str, message_id: &str) -> Option<ApprovalMessage> {
    (!message_id.is_empty()).then(|| ApprovalMessage {
        kind: kind.to_owned(),
        channel: channel.to_owned(),
        message_id: message_id.to_owned(),
        team_id: None,
        is_direct: false,
    })
}

fn teams_service_url(
    teams: &MicrosoftTeamsClient,
    stored: Option<&str>,
) -> Result<String, WorkflowError> {
    teams.service_url_of(stored).map_err(|err| {
        WorkflowError::ServiceUnavailable(format!("Microsoft Teams serviceUrl invalid: {err}"))
    })
}

/// The post about a request, with its buttons signed for where `message` is.
fn mattermost_post(input: &WorkflowApprovalCardInput, message: &ApprovalMessage) -> Value {
    let place = message.team_id.as_deref().map(|team_id| MattermostPlace {
        team_id,
        direct_channel_id: message.is_direct.then_some(message.channel.as_str()),
    });
    let card = build_mattermost_approval_card(input, place);
    json!({
        "message": fit_text_to_length(
            &card.text,
            MATTERMOST_MAX_MESSAGE_CHARS,
            TRUNCATED_TEXT_NOTE,
        ),
        "props": card.props,
    })
}

/// The bot of a project's Mattermost server.
struct ConnectedMattermost<'a> {
    backend: &'a LiveIntegrationBackend,
    server_url: String,
    access_token: String,
    /// The team the project is connected to.
    team_id: Option<String>,
}

impl ConnectedMattermost<'_> {
    /// One call, made once.
    async fn ask(
        &self,
        method: &Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Value, NotDone<ServerError>> {
        let answer = self
            .backend
            .call_mattermost_server(method.clone(), url, &self.access_token, body)
            .await
            .map_err(|not_done| not_done.map(|error| ServerError::unanswered(error.to_string())))?;
        let (server, said) = (WorkspaceType::Mattermost, json_answer(&answer.body));
        answer_or_refusal(server, answer.status, said, &self.access_token).map_err(|error| {
            NotDone {
                error,
                failure: Failure::of_status(answer.status.as_u16()),
                asked_wait: asked_wait(&answer.headers),
            }
        })
    }
}

#[async_trait]
impl MattermostBot for ConnectedMattermost<'_> {
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        let url = format!("{}{path}", self.server_url);
        let tries = self.backend.chat_tries(WayOut::to_own_chat(&method, path));
        let answered = tries.run(|| self.ask(&method, &url, body)).await;
        answered.map_err(|not_done| not_done.error)
    }
}
