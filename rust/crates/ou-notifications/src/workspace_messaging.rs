//! Live PostgreSQL-backed [`WorkspaceMessaging`] engine (`#14450`):
//! - What is said of a record in Slack, Microsoft Teams, Mattermost and Matrix, and the channels
//!   opened for it ([`crate::record_channels`]).
//! - The message that follows an on-call run.
//! - Security playbook approval messages and refreshes.
//! - What was said in a record's channels, for Generate with AI ([`LiveWorkspaceMessaging::channel_messages`]).
//! - Workspace app health checks. On-call user groups are kept in step by
//!   [`crate::workspace_user_groups`], workspace summaries are posted by
//!   [`crate::workspace_bot_posts`], and reactions become notes in
//!   [`crate::microsoft_teams_reaction_notes`].

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, NewRecordPost, OnCallRunReader, PlaybookApproval,
    PlaybookApprovalDirectMessage, PlaybookApprovalRendered, WaitingPosts, WorkspaceAccount,
    WorkspaceChannelNameSource, WorkspaceChannelsCreated, WorkspaceEventType,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::PgService;
use ou_http_kit::SsrfPolicy;
use ou_runtime::again::until_it_works;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::handlebars::is_js_space;
use crate::playbook_approval::message::ApprovalAsk;
use crate::playbook_approval::{
    acts_on_entities, read_approval_evidence, read_run_approval, undo_action_of,
    ApprovalSigningKey, ApprovalSource, ApprovalTargetView, ApprovalWords, EvidenceOf,
    PlaybookApprovalEvidenceReader, RunApproval, Standing, StoredRun,
};
use crate::record_channels::live::{blocks_json, blocks_of, content_hash, find};
use crate::record_channels::post::{appended_blocks_drawn_in, LivePost};
use crate::record_channels::reads::Connection;
use crate::record_channels::record::channels_of;
use crate::record_channels::RecordChannels;
use crate::slack::SlackClient;
use crate::teams::MicrosoftTeamsClient;
use crate::workspace_bot_posts::{slack_blocks_of, teams_card_of, WorkspaceBotPosts};
use crate::workspace_people;
use crate::workspace_user_groups::teams::TeamsAppCredentials;
#[cfg(any(test, feature = "testkit"))]
use std::time::Duration;

/// How many pages of a channel's messages are read at most.
pub(crate) const MAX_CHANNEL_HISTORY_PAGES: usize = 10;

/// One message of a Slack or Microsoft Teams channel (`WorkspaceChannelMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelMessage {
    /// What it says.
    pub text: String,
    /// The chat's id of its author.
    pub user_id: Option<String>,
    /// The chat's name of its author.
    pub username: Option<String>,
    /// When it was posted.
    pub timestamp: DateTime<Utc>,
}

/// Live PostgreSQL-backed implementation of [`WorkspaceMessaging`].
#[derive(Clone)]
pub struct LiveWorkspaceMessaging {
    records: RecordChannels,
    /// The installation's token signing key, which a playbook step's approval buttons are signed
    /// under: until it is known an approval's message carries Open Case only.
    approval_signing_key: ApprovalSigningKey,
    /// Optional security-domain evidence reader for threat intel and not-own-address lines.
    approval_evidence: Option<Arc<dyn PlaybookApprovalEvidenceReader>>,
}

impl fmt::Debug for LiveWorkspaceMessaging {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveWorkspaceMessaging")
            .field("records", &self.records)
            .finish_non_exhaustive()
    }
}

impl LiveWorkspaceMessaging {
    /// Builds a live workspace messaging engine from a PostgreSQL pool and [`PgService`].
    pub fn new(pool: PgPool, service: Arc<PgService>, public_base_url: impl Into<String>) -> Self {
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service));
        Self {
            records: RecordChannels::new(pool, service, posts, public_base_url),
            approval_signing_key: ApprovalSigningKey::default(),
            approval_evidence: None,
        }
    }

    /// Signs a playbook step's approval buttons under `key`, the installation's token signing key
    /// (`TokenSigningKey.get`), once it is known.
    #[must_use]
    pub fn with_approval_signing_key(mut self, key: ApprovalSigningKey) -> Self {
        self.approval_signing_key = key;
        self
    }

    /// Reads threat-intel and not-own-address evidence for playbook approval messages.
    #[must_use]
    pub fn with_playbook_approval_evidence(
        mut self,
        evidence: Arc<dyn PlaybookApprovalEvidenceReader>,
    ) -> Self {
        self.approval_evidence = Some(evidence);
        self
    }

    /// A playbook step's approval as it stands now (`SecurityPlaybookApprovalReader.read`), for
    /// its message to be worded for each reader. `Ok(None)` for a run, step or case that is not
    /// there; `Err` when PostgreSQL could not be read (`#21808`).
    async fn playbook_approval_ask(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        step_index: u32,
    ) -> Result<Option<ApprovalAsk>, sqlx::Error> {
        let Some(row) = sqlx::query(
            r#"SELECT "securityCaseId", "securityPlaybookId", "securityAutomaticResponsePolicyId",
                      "trigger", "status", "steps", "stepResults", "triggeredByUserId",
                      "playbookName"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.records.pool)
        .await?
        else {
            return Ok(None);
        };
        let status: String = row
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten()
            .unwrap_or_default();
        let trigger: String = row
            .try_get::<Option<String>, _>("trigger")
            .ok()
            .flatten()
            .unwrap_or_default();
        let steps: Value = row
            .try_get::<Option<Value>, _>("steps")
            .ok()
            .flatten()
            .unwrap_or(Value::Null);
        let results: Value = row
            .try_get::<Option<Value>, _>("stepResults")
            .ok()
            .flatten()
            .unwrap_or(Value::Null);
        let playbook_name: String = row
            .try_get::<Option<String>, _>("playbookName")
            .ok()
            .flatten()
            .unwrap_or_default();
        let Some(approval) = read_run_approval(
            &StoredRun {
                project_id,
                run_id,
                security_case_id: row
                    .try_get::<Option<Uuid>, _>("securityCaseId")
                    .ok()
                    .flatten(),
                security_playbook_id: row
                    .try_get::<Option<Uuid>, _>("securityPlaybookId")
                    .ok()
                    .flatten(),
                automatic_response_policy_id: row
                    .try_get::<Option<Uuid>, _>("securityAutomaticResponsePolicyId")
                    .ok()
                    .flatten(),
                trigger: &trigger,
                status: &status,
                steps: &steps,
                step_results: &results,
                started_by: row
                    .try_get::<Option<Uuid>, _>("triggeredByUserId")
                    .ok()
                    .flatten(),
                playbook_name: &playbook_name,
            },
            step_index,
        ) else {
            return Ok(None);
        };
        let Some(case) = sqlx::query(
            r#"SELECT "caseNumberWithPrefix", "title", "entities" FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(approval.round.security_case_id)
        .bind(project_id)
        .fetch_optional(&self.records.pool)
        .await?
        else {
            return Ok(None);
        };
        let case_number: String = case
            .try_get::<Option<String>, _>("caseNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|number| !number.is_empty())
            .unwrap_or_else(|| "Case".to_owned());
        let case_title: String = case
            .try_get::<Option<String>, _>("title")
            .ok()
            .flatten()
            .unwrap_or_default();
        let case_entities: Option<Value> = case.try_get("entities").ok().flatten();

        let base = self.records.public_base_url.trim_end_matches('/');
        let case_url = format!(
            "{base}/dashboard/{project_id}/security-events/cases/{}/playbook-runs",
            approval.round.security_case_id
        );

        // Connection name, when the step acts through a connection.
        let connection_name: Option<String> = match approval.connection_id {
            Some(conn_id) => sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "name" FROM "SecurityEventConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(project_id)
            .fetch_optional(&self.records.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .filter(|n| !n.trim().is_empty()),
            None => None,
        };

        let decided_by = match &approval.standing {
            Standing::Approved {
                decided_by: Some(user_id),
                ..
            }
            | Standing::Rejected {
                decided_by: Some(user_id),
                ..
            } => self.person_name(*user_id).await,
            _ => String::new(),
        };
        let targets = self.approval_targets(&approval.targets).await;
        let source = self.approval_source(project_id, &approval).await;
        let acts_on = acts_on_entities(&approval.action);
        let evidence = read_approval_evidence(
            &self.records.pool,
            self.approval_evidence.as_deref(),
            &EvidenceOf {
                project_id,
                case_id: approval.round.security_case_id,
                action: &approval.action,
                targets: &approval.targets,
                case_entities: case_entities.as_ref(),
            },
        )
        .await;
        let undo_action = acts_on.then(|| undo_action_of(&approval.action)).flatten();
        Ok(Some(ApprovalAsk {
            approval,
            case_number,
            case_title,
            case_url,
            connection_name,
            decided_by,
            targets,
            source,
            evidence,
            undo_action,
        }))
    }

    /// The step's targets as its result stores them, with the name of whoever undid one.
    async fn approval_targets(&self, targets: &[Value]) -> Vec<ApprovalTargetView> {
        let mut views = Vec::with_capacity(targets.len());
        for raw_target in targets {
            let text_field = |key: &str| {
                raw_target
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let opt_field = |key: &str| {
                raw_target
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            };
            let state = text_field("state");
            let undone_by_name = if state == "Undone" {
                match raw_target
                    .get("undoneByUserId")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::try_parse(id).ok())
                {
                    Some(uid) => {
                        let name = self.person_name(uid).await;
                        (!name.is_empty()).then_some(name)
                    }
                    None => None,
                }
            } else {
                None
            };
            let undone_at = raw_target
                .get("undoneAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let view = ApprovalTargetView {
                value: text_field("value"),
                reason: text_field("reason"),
                state,
                detail: opt_field("detail"),
                protected_by: opt_field("protectedBy"),
                undone_by_name,
                undone_at,
            };
            if !view.value.is_empty() {
                views.push(view);
            }
        }
        views
    }

    /// Source sentence (`SecurityPlaybookApprovalReader.getSource`).
    async fn approval_source(&self, project_id: Uuid, approval: &RunApproval) -> ApprovalSource {
        if approval.trigger == "OneUptime AI" {
            ApprovalSource::OneUptimeAi
        } else if let Some(policy_id) = approval.automatic_response_policy_id {
            let policy_name = sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "name" FROM "SecurityAutomaticResponsePolicy"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(policy_id)
            .bind(project_id)
            .fetch_optional(&self.records.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .unwrap_or_else(|| approval.playbook_name.clone());
            ApprovalSource::AutomaticResponse { policy_name }
        } else if let Some(started_by) = approval.started_by {
            let starter_name = self.person_name(started_by).await;
            if !starter_name.is_empty() {
                ApprovalSource::Person {
                    person_name: starter_name,
                    playbook_name: if approval.is_one_step_run {
                        String::new()
                    } else {
                        approval.playbook_name.clone()
                    },
                }
            } else {
                ApprovalSource::Playbook {
                    playbook_name: approval.playbook_name.clone(),
                    trigger: "Manual".to_owned(),
                }
            }
        } else {
            ApprovalSource::Playbook {
                playbook_name: approval.playbook_name.clone(),
                trigger: approval.trigger.clone(),
            }
        }
    }

    /// How a message names a member (`FeedPersonName.getMemberName`): their name, else the part
    /// of their address before the "@"; empty for nobody.
    async fn person_name(&self, user_id: Uuid) -> String {
        let row = sqlx::query(r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1"#)
            .bind(user_id)
            .fetch_optional(&self.records.pool)
            .await
            .ok()
            .flatten();
        let Some(row) = row else {
            return String::new();
        };
        let name: Option<String> = row.try_get("name").ok().flatten();
        let email: Option<String> = row.try_get("email").ok().flatten();
        member_name(name.as_deref(), email.as_deref())
    }

    /// The connections through which what the project's chats show already is changed; none when
    /// they cannot be read.
    async fn connections_to_update(&self, project_id: &str) -> Option<Vec<Connection>> {
        let read = until_it_works("reading a project's connections to its chats", || {
            self.records.connections(project_id)
        });
        match read.await {
            Ok(connections) => Some(connections),
            Err(why) => {
                tracing::error!(project_id, %why, "what a chat shows could not be changed");
                None
            }
        }
    }

    /// Overrides the Slack client (e.g., to point at a local mock server in tests).
    #[must_use]
    pub fn with_slack_client(mut self, slack: SlackClient) -> Self {
        self.records.posts = self.records.posts.with_slack_client(slack);
        self
    }

    /// Overrides the Microsoft Teams client.
    #[must_use]
    pub fn with_teams_client(mut self, teams: MicrosoftTeamsClient) -> Self {
        self.records.posts = self.records.posts.with_teams_client(teams);
        self
    }

    /// Overrides the Microsoft Teams app this server is configured with.
    #[must_use]
    pub fn with_teams_app(mut self, app: TeamsAppCredentials) -> Self {
        self.records.posts = self.records.posts.with_teams_app(app);
        self
    }

    /// Overrides the SSRF policy (for Mattermost / Matrix tests).
    #[must_use]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.records.posts = self.records.posts.with_ssrf_policy(policy);
        self
    }

    /// How long a record's changes settle before its channels' topic follows them: five seconds,
    /// so several edits are one update of the topic.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_topic_settle_time(mut self, settle: Duration) -> Self {
        self.records = self.records.with_settle_time(settle);
        self
    }

    /// Waits until every background post or archive queued via `post_message_soon` or
    /// `archive_record_channels` has finished delivering.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn finish_queued_posts(&self) {
        self.records.finish_queued_tasks().await;
    }

    /// The project's connections. None when they cannot be read, which is logged.
    async fn connections(&self, project_id: &str) -> Vec<Connection> {
        let connections = self.records.connections(project_id).await;
        connections.unwrap_or_else(|unread| {
            tracing::error!(
                project_id,
                "A project's chats are taken as not connected: {unread}"
            );
            Vec::new()
        })
    }

    /// What was said in a record's channels since `oldest`, oldest first, at most `limit`
    /// messages of each (`getWorkspaceMessagesForIncident`). `channels` is the record's
    /// `postUpdatesToWorkspaceChannels`; one that cannot be read adds nothing.
    pub async fn channel_messages(
        &self,
        project_id: &str,
        channels: &Value,
        limit: usize,
        oldest: Option<DateTime<Utc>>,
    ) -> Vec<ChannelMessage> {
        let channels = channels_of(Some(channels)).unwrap_or_default();
        let (false, Ok(id)) = (channels.is_empty(), Uuid::try_parse(project_id)) else {
            return Vec::new();
        };
        let connections = self.connections(project_id).await;
        let posts = &self.records.posts;
        let mut messages = Vec::new();
        for channel in &channels {
            let of_channel =
                |connection: &&Connection| connection.workspace_type == channel.workspace_type;
            let Some(Connection { auth, .. }) = connections.iter().find(of_channel) else {
                continue;
            };
            let read = match (channel.workspace_type, channel.team_id.as_deref()) {
                (WorkspaceType::Slack, _) => posts
                    .slack_client()
                    .channel_messages(&auth.auth_token, &channel.id, limit, oldest)
                    .await
                    .map_err(|error| error.to_string()),
                (WorkspaceType::MicrosoftTeams, Some(team_id)) => {
                    match posts.graph_token(id, auth).await {
                        Ok(token) => posts
                            .teams_client()
                            .channel_messages(&token, team_id, &channel.id, limit, oldest)
                            .await
                            .map_err(|error| error.to_string()),
                        Err(why) => Err(why),
                    }
                }
                _ => continue,
            };
            match read {
                Ok(read) => messages.extend(read),
                Err(error) => {
                    tracing::error!(project_id, channel_id = %channel.id, "could not read a channel's messages: {error}");
                }
            }
        }
        messages.sort_by_key(|message| message.timestamp);
        messages
    }
}

/// The ids that read as one.
fn ids_of(ids: &[String]) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect()
}

#[async_trait]
impl WorkspaceMessaging for LiveWorkspaceMessaging {
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        match self.records.read(record).await {
            Ok(Some(reads)) => self.records.open(&reads, name, is_private).await,
            Ok(None) => WorkspaceChannelsCreated::default(),
            Err(why) => {
                tracing::error!(record_id = %record.id, %why, "a record's channels were not opened");
                WorkspaceChannelsCreated::default()
            }
        }
    }

    async fn announce_record(&self, new: &NewRecordPost<'_>) -> Result<(), String> {
        let announced = self.records.announce(new).await;
        announced.map_err(|why| why.to_string())
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        match self.records.read(record).await {
            Ok(Some(reads)) => self.records.open_for_rules_that_now_match(&reads).await,
            Ok(None) => Vec::new(),
            Err(why) => {
                tracing::error!(record_id = %record.id, %why, "a record's channels were not opened");
                Vec::new()
            }
        }
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        if members.is_empty() {
            return;
        }
        let project_id = &record.project_id;
        if let Some(connections) = self.connections_to_update(project_id).await {
            self.records
                .note_not_added(&connections, record, members)
                .await;
        }
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.records.post_message(message).await
    }

    async fn post_message_soon(&self, message: &WorkspaceMessage) {
        self.records.post_message_soon(message).await;
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.post_waiting(WaitingPosts::OfNewRecord(record), false)
            .await
    }

    async fn post_waiting(
        &self,
        waiting: WaitingPosts<'_>,
        is_last_try: bool,
    ) -> Result<(), String> {
        let posted = self.records.post_waiting(waiting, is_last_try).await;
        posted.map_err(|why| why.to_string())
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.records.post_messages_together(messages).await;
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        let connections = self.connections(project_id).await.into_iter();
        connections
            .map(|connection| connection.workspace_type)
            .collect()
    }

    async fn account_in_workspace(
        &self,
        project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        // Only Slack is asked what it calls somebody, with the project's token.
        let auth_token = if workspace_type == WorkspaceType::Slack {
            self.connections(project_id)
                .await
                .into_iter()
                .find(|connection| connection.workspace_type == workspace_type)?
                .auth
                .auth_token
        } else {
            String::new()
        };
        workspace_people::account(
            &self.records.pool,
            self.records.posts.slack_client(),
            &auth_token,
            project_id,
            user_id,
            workspace_type,
        )
        .await
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.records
            .invite_joined(record, &ids_of(user_ids), reason)
            .await;
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.records.invite_teams(record, &ids_of(team_ids)).await;
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        self.records.archive(record, markdown).await;
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.records.refresh_topic_soon(record);
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.records.refresh_card_soon(record);
    }

    async fn draw_on_call_run(
        &self,
        project_id: &str,
        run_id: &str,
        reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        self.records
            .draw_on_call_run(project_id, run_id, reader)
            .await
    }

    async fn draw_on_call_run_later(&self, run_id: &str) {
        if let Ok(run_id) = Uuid::try_parse(run_id) {
            self.records.draw_run_later(run_id);
        }
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.try_post_playbook_approval(approval).await.unwrap_or(0)
    }

    async fn try_post_playbook_approval(
        &self,
        approval: &PlaybookApproval,
    ) -> Result<usize, String> {
        let (Ok(project_id), Ok(run_id)) = (
            Uuid::try_parse(&approval.project_id),
            Uuid::try_parse(&approval.run_id),
        ) else {
            return Ok(0);
        };
        let ask = match until_it_works("reading a playbook's approval for the chats", || {
            self.playbook_approval_ask(project_id, run_id, approval.step_index)
        })
        .await
        {
            Ok(Some(ask)) => ask,
            Ok(None) => return Ok(0),
            Err(why) => {
                tracing::error!(
                    run_id = %approval.run_id,
                    %why,
                    "a security playbook's approval could not be read for the chats"
                );
                return Err(why.to_string());
            }
        };
        let record = WorkspaceRecord::new(
            &approval.project_id,
            WorkspaceEventType::SecurityCase,
            ask.approval.round.security_case_id.to_string(),
        );
        let blocks = ask.blocks(
            ApprovalWords::in_english(),
            None,
            self.approval_signing_key.get(),
        );
        let key = format!(
            "{}{}",
            playbook_approvals_key(&approval.run_id),
            approval.step_index
        );
        let told = LivePost {
            key: &key,
            blocks: &blocks,
            text: None,
            data: json!({ "leadBlocks": blocks_json(&blocks) }),
        };
        // It reads everything before it posts anything.
        let posted = until_it_works("posting a playbook's approval in the chats", || {
            self.records.post_everywhere(
                &record,
                &[WorkspaceUpdateKind::ApprovalRequested],
                false,
                &told,
            )
        });
        match posted.await {
            Ok(places) => Ok(places.len()),
            Err(why) => {
                tracing::error!(
                    run_id = %approval.run_id,
                    %why,
                    "a security playbook's approval was not asked for in the chats"
                );
                Err(why.to_string())
            }
        }
    }

    async fn render_playbook_approval(
        &self,
        approval: &PlaybookApproval,
        languages: &[&str],
    ) -> Option<PlaybookApprovalRendered> {
        let (Ok(project_id), Ok(run_id)) = (
            Uuid::try_parse(&approval.project_id),
            Uuid::try_parse(&approval.run_id),
        ) else {
            return None;
        };
        let ask = match until_it_works("reading a playbook's approval to render", || {
            self.playbook_approval_ask(project_id, run_id, approval.step_index)
        })
        .await
        {
            Ok(Some(ask)) => ask,
            Ok(None) => return None,
            Err(why) => {
                tracing::error!(
                    run_id = %approval.run_id,
                    %why,
                    "a security playbook's approval could not be read to render"
                );
                return None;
            }
        };
        let message_key = format!(
            "{}{}",
            playbook_approvals_key(&approval.run_id),
            approval.step_index
        );
        let direct_messages = languages
            .iter()
            .map(|&language| {
                let words = ApprovalWords::in_language(Some(language));
                let blocks_in =
                    |workspace| ask.blocks(words, Some(workspace), self.approval_signing_key.get());
                let slack = blocks_in(WorkspaceType::Slack);
                PlaybookApprovalDirectMessage {
                    language: language.to_owned(),
                    slack_blocks: slack_blocks_of(&slack),
                    teams_card: teams_card_of(&blocks_in(WorkspaceType::MicrosoftTeams)),
                    notification_text: ask.notification_text(words),
                    message_key: message_key.clone(),
                    content_hash: content_hash(&slack),
                }
            })
            .collect();
        Some(PlaybookApprovalRendered {
            email: ask.email(),
            direct_messages,
        })
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        let (Ok(pid), Ok(run_uuid)) = (Uuid::try_parse(project_id), Uuid::try_parse(run_id)) else {
            return;
        };
        let prefix = playbook_approvals_key(run_id);
        // The steps whose approval was posted: the last part of each kept message's key.
        let keys = sqlx::query_scalar::<_, String>(
            r#"SELECT DISTINCT "messageKey" FROM "WorkspaceLiveMessage"
               WHERE "projectId" = $1 AND starts_with("messageKey", $2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&prefix)
        .fetch_all(&self.records.pool)
        .await;
        let keys = match keys {
            Ok(keys) if !keys.is_empty() => keys,
            Ok(_) => return,
            Err(error) => {
                tracing::error!(
                    run_id,
                    error = %error,
                    "a security playbook's approval messages could not be read"
                );
                return;
            }
        };
        let Some(connections) = self.connections_to_update(project_id).await else {
            return;
        };
        for key in keys {
            let Some(step_index) = key
                .strip_prefix(prefix.as_str())
                .and_then(|index| index.parse::<u32>().ok())
            else {
                continue;
            };
            // Held while the run is read and drawn: of two passes a moment apart, the newer is
            // drawn last.
            let _lock = self.records.lock(&key).await;
            // A step that still waits says what it said: nothing is drawn again.
            let ask = match until_it_works("reading a playbook's approval to refresh", || {
                self.playbook_approval_ask(pid, run_uuid, step_index)
            })
            .await
            {
                Ok(Some(ask)) if !ask.is_waiting() => ask,
                Ok(_) => continue,
                Err(why) => {
                    tracing::error!(
                        run_id,
                        %why,
                        "a security playbook's approval could not be read to refresh"
                    );
                    continue;
                }
            };
            let kept = match find(&self.records.pool, pid, &key, None).await {
                Ok(kept) => kept,
                Err(error) => {
                    tracing::error!(
                        run_id,
                        error = %error,
                        "a security playbook's approval messages could not be read"
                    );
                    continue;
                }
            };
            for copy in &kept {
                let Some(connection) = connections
                    .iter()
                    .find(|connection| connection.workspace_type == copy.workspace_type)
                else {
                    continue;
                };
                // In the language it was sent in; a channel's copy names none, and is in English.
                let words =
                    ApprovalWords::in_language(copy.data.get("language").and_then(Value::as_str));
                let blocks = ask.blocks(words, Some(copy.workspace_type), None);
                let text = ask.notification_text(words);
                if let Err(error) = self
                    .records
                    .update_kept(
                        pid,
                        connection,
                        copy,
                        &blocks,
                        Some(text.as_str()),
                        &copy.data,
                    )
                    .await
                {
                    tracing::error!(
                        run_id,
                        error = %error,
                        "a security playbook's approval message could not be updated"
                    );
                }
            }
        }
    }

    async fn start_video_calls_for_record(&self, record: &WorkspaceRecord) -> Result<(), String> {
        let started = self.records.start_video_calls_for_record(record).await;
        started.map_err(|why| why.to_string())
    }

    async fn refresh_kept_message_blocks(
        &self,
        project_id: &str,
        message_key: &str,
        blocks: &[WorkspaceMessageBlocks],
    ) {
        let Ok(pid) = Uuid::try_parse(project_id) else {
            return;
        };
        let Some(_lock) = self.records.lock(message_key).await else {
            return;
        };
        let kept = match find(&self.records.pool, pid, message_key, None).await {
            Ok(kept) => kept,
            Err(error) => {
                tracing::error!(
                    project_id,
                    message_key,
                    error = %error,
                    "kept workspace messages could not be read for refresh"
                );
                return;
            }
        };
        if kept.is_empty() {
            return;
        }
        let Some(connections) = self.connections_to_update(project_id).await else {
            return;
        };
        for copy in &kept {
            let Some(connection) = connections
                .iter()
                .find(|connection| connection.workspace_type == copy.workspace_type)
            else {
                continue;
            };
            let appended = appended_blocks_drawn_in(blocks, copy.workspace_type);
            if appended.is_empty() {
                continue;
            }
            let mut full = blocks_of(copy.data.get("leadBlocks"));
            full.extend(appended);
            if let Err(error) = self
                .records
                .update_kept(pid, connection, copy, &full, None, &copy.data)
                .await
            {
                tracing::error!(
                    project_id,
                    message_key,
                    error = %error,
                    "a kept workspace message could not be updated in place"
                );
            }
        }
    }
}

/// What the keys of a run's approval messages start with, before the step
/// (`forSecurityPlaybookApproval`).
fn playbook_approvals_key(run_id: &str) -> String {
    format!("SecurityPlaybookApproval:{}:", run_id.to_lowercase())
}

/// `FeedPersonNameRule.getMemberName`: a member's name - trimmed, and none when it holds an
/// address - else the part of their address before its last "@"; empty when neither.
fn member_name(name: Option<&str>, email: Option<&str>) -> String {
    let name = name.unwrap_or_default().trim_matches(is_js_space);
    if !name.is_empty() && !name.contains('@') {
        return name.to_owned();
    }
    let address = email.unwrap_or_default().trim_matches(is_js_space);
    let Some(at) = address.rfind('@').filter(|at| *at > 0) else {
        return String::new();
    };
    let local = &address[..at];
    let local = local
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(local)
        .trim_matches(is_js_space);
    if local.contains('@') {
        String::new()
    } else {
        local.to_owned()
    }
}

#[cfg(test)]
mod workspace_messaging_unit_tests {
    use super::*;
    use crate::playbook_approval::{ApprovalEvidence, ApprovalRound};
    use ou_db_pg::workspace_messaging::WorkspaceMessaging;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
    use serde_json::json;

    #[derive(Debug)]
    struct StubEvidenceReader;

    #[async_trait]
    impl PlaybookApprovalEvidenceReader for StubEvidenceReader {
        async fn threat_intel_values(
            &self,
            _project_id: Uuid,
            entity_values: &[String],
            _limit: usize,
        ) -> Vec<String> {
            entity_values.to_vec()
        }

        async fn not_own_addresses(
            &self,
            _project_id: Uuid,
            proposed_values: &[String],
            _limit: usize,
        ) -> Vec<String> {
            proposed_values.to_vec()
        }
    }

    #[tokio::test]
    async fn member_name_approval_headlines_targets_source_and_evidence(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // member_name across all branches: name, email with quotes, email with @ in local, no @, empty
        assert_eq!(member_name(Some("Alice"), Some("a@b.com")), "Alice");
        assert_eq!(
            member_name(Some("a@b.com"), Some("\"bob\"@example.com")),
            "bob"
        );
        assert_eq!(member_name(None, Some("a@b@example.com")), "");
        assert_eq!(member_name(None, Some("not-an-email")), "");
        assert_eq!(
            member_name(Some("   "), Some("  carol@example.com  ")),
            "carol"
        );

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc));
        let live = LiveWorkspaceMessaging {
            records: RecordChannels::new(pool.clone(), svc, posts, "https://app.test"),
            approval_signing_key: ApprovalSigningKey::default(),
            approval_evidence: Some(Arc::new(StubEvidenceReader)),
        };

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let case_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'WM Test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("wm-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Dana', 'dana@wm.test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(user_id)
        .bind(format!("u-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        // Seed SecurityCaseStatus, SecurityCasePriority, SecurityCase, SecurityDetection with u64/i64/f64 outcomes
        let status_id = Uuid::new_v4();
        let prio_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Open', 'open', '#f00', 1, NOW(), NOW(), 1)"#,
        )
        .bind(status_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'High', 'high', '#f00', 1, NOW(), NOW(), 1)"#,
        )
        .bind(prio_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityCase" ("_id", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "detectionCount", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Suspicious IP', $3, $4, 1, NOW(), NOW(), 1)"#,
        )
        .bind(case_id)
        .bind(project_id)
        .bind(status_id)
        .bind(prio_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityDetection" ("_id", "projectId", "securityCaseId", "title", "fingerprint", "severity", "source", "eventCount", "fireCount", "matchedEvents", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'SQLi', 'fp-1', 'High', 'WAF', 10, 1, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(case_id)
        .bind(json!({
            "outcomes": {
                SecurityEventRequestOutcome::Rejected.as_str(): 4,
                SecurityEventRequestOutcome::ReachedApp.as_str(): 2.5,
                SecurityEventRequestOutcome::Errored.as_str(): -1,
                SecurityEventRequestOutcome::ReachedDatabase.as_str(): 1.0
            }
        }))
        .execute(&pool)
        .await?;

        let make_approval = |standing: Standing, started_by: Option<Uuid>| RunApproval {
            round: ApprovalRound {
                project_id,
                run_id,
                security_case_id: case_id,
                step_index: 0,
                step_id: "s1".to_owned(),
                targets_digest: "d1".to_owned(),
            },
            action: "BlockIp".to_owned(),
            connection_id: None,
            targets: vec![
                json!({
                    "value": "1.2.3.4",
                    "reason": "Threat Intel",
                    "state": "Undone",
                    "undoneByUserId": user_id.to_string(),
                    "undoneAt": "2026-01-01T00:00:00Z"
                }),
                json!({
                    "value": "5.6.7.8",
                    "reason": "Rule",
                    "state": "Undone"
                }),
            ],
            standing,
            started_by,
            playbook_name: "Block Attackers".to_owned(),
            trigger: "Manual".to_owned(),
            is_one_step_run: false,
            automatic_response_policy_id: None,
        };

        // Who decided is named, and how the step went is said, as the run is stored.
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" ("_id", "projectId", "securityCaseId", "playbookName", "trigger", "status", "steps", "currentStepIndex", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'Block Attackers', 'Manual', 'Queued', $4, 0, NOW(), NOW(), 1)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .bind(case_id)
        .bind(json!([{ "id": "s1", "action": "Block Address" }]))
        .execute(&pool)
        .await?;
        let decided = |decision: &str, by: Option<Uuid>| {
            json!({
                "decision": decision,
                "decidedByUserId": by,
                "decidedAt": "2026-01-01T10:00:00Z"
            })
        };
        for (status, result, said) in [
            (
                "Failed",
                json!({
                    "stepId": "s1",
                    "status": "Failed",
                    "error": "WAF timeout",
                    "completedAt": "2026-01-01T10:05:00Z",
                    "approval": decided("Approved", Some(user_id))
                }),
                "Approved by Dana at 10:00 UTC Failed at 10:05 UTC: WAF timeout",
            ),
            (
                "Cancelled",
                json!({ "stepId": "s1", "approval": decided("Approved", None) }),
                "Approved by Someone at 10:00 UTC The run was cancelled before this step ran.",
            ),
            (
                "Rejected",
                json!({ "stepId": "s1", "approval": decided("Rejected", Some(user_id)) }),
                "Rejected by Dana at 10:00 UTC. Nothing was done.",
            ),
        ] {
            sqlx::query(
                r#"UPDATE "SecurityPlaybookRun" SET "status" = $2, "stepResults" = $3
                   WHERE "_id" = $1"#,
            )
            .bind(run_id)
            .bind(status)
            .bind(json!([result]))
            .execute(&pool)
            .await?;
            let ask = live
                .playbook_approval_ask(project_id, run_id, 0)
                .await?
                .ok_or("no approval was read")?;
            assert_eq!(ask.notification_text(ApprovalWords::in_english()), said);
        }

        // approval_targets with undoneByUserId (found + None)
        let app_obj = make_approval(Standing::Waiting, Some(Uuid::new_v4()));
        let undone_by: Vec<Option<String>> = live
            .approval_targets(&app_obj.targets)
            .await
            .into_iter()
            .map(|target| target.undone_by_name)
            .collect();
        assert_eq!(undone_by, [Some("Dana".to_owned()), None]);

        // approval_source: started_by user missing from DB -> falls back to Manual Playbook
        let src = live.approval_source(project_id, &app_obj).await;
        assert!(matches!(src, ApprovalSource::Playbook { trigger, .. } if trigger == "Manual"));

        // The evidence behind a block, every line of it in the order it is said: a detection's
        // counts are whole, and one below zero is none.
        let case_entities = json!([
            { "value": "1.2.3.4" },
            { "value": "9.9.9.9" },
            { "value": "  " }
        ]);
        let targets = [
            json!({ "value": "1.2.3.4", "reason": "Threat Intel", "state": "Proposed" }),
            json!({ "value": "5.6.7.8", "reason": "Rule", "state": "Protected" }),
        ];
        let block = EvidenceOf {
            project_id,
            case_id,
            action: "Block Address",
            targets: &targets,
            case_entities: Some(&case_entities),
        };
        assert_eq!(
            read_approval_evidence(&pool, Some(&StubEvidenceReader), &block).await,
            [
                ApprovalEvidence::Requests {
                    rejected: 4,
                    reached_app: 2,
                    errored: 0,
                    reached_database: 1,
                },
                ApprovalEvidence::ThreatIntel(vec!["9.9.9.9".to_owned()]),
                ApprovalEvidence::NotProtected,
                ApprovalEvidence::NotOwnAddress(vec!["1.2.3.4".to_owned()]),
            ]
        );

        // invite_teams trait method
        WorkspaceMessaging::invite_teams(
            &live,
            &WorkspaceRecord::new(
                project_id.to_string(),
                WorkspaceEventType::Incident,
                Uuid::new_v4().to_string(),
            ),
            &[Uuid::new_v4().to_string()],
        )
        .await;
        Ok(())
    }

    /// Regression for #21808 (Site 2): `playbook_approval_ask` distinguishes a failed database
    /// read (`Err`) from a missing run (`Ok(None)`).
    #[tokio::test]
    async fn playbook_approval_ask_returns_err_on_db_failure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let live = LiveWorkspaceMessaging::new(dead_pool, service, "https://oneuptime.test");
        let res = live
            .playbook_approval_ask(Uuid::new_v4(), Uuid::new_v4(), 0)
            .await;
        assert!(res.is_err(), "failed DB read must return Err, not Ok(None)");
        Ok(())
    }
}
