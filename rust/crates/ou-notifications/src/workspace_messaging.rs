//! Live PostgreSQL-backed [`WorkspaceMessaging`] engine (`#14450`):
//! - What is said of a record in Slack, Microsoft Teams, Mattermost and Matrix, and the channels
//!   opened for it ([`crate::record_channels`]).
//! - Live on-call policy run messages (`WorkspaceLiveMessage`) with coalesced refreshes.
//! - Security playbook approval messages and refreshes.
//! - What was said in a record's channels, for Generate with AI ([`LiveWorkspaceMessaging::channel_messages`]).
//! - Workspace app health checks. On-call user groups are kept in step by
//!   [`crate::workspace_user_groups`], workspace summaries are posted by
//!   [`crate::workspace_bot_posts`], and reactions become notes in
//!   [`crate::microsoft_teams_reaction_notes`].

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, PlaybookApprovalDirectMessage,
    PlaybookApprovalEmailEvidence, PlaybookApprovalRendered, WorkspaceAccount,
    WorkspaceChannelNameSource, WorkspaceChannelsCreated, WorkspaceEventType,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_http_kit::SsrfPolicy;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::handlebars::is_js_space;
use crate::playbook_approval::{
    acts_on_entities, decision_buttons, read_run_approval, undo_action_of, word_action_markdown,
    word_action_text, word_evidence_markdown, word_evidence_text, word_source_markdown,
    word_target_markdown, word_target_text, word_undo_markdown, word_undo_text, ApprovalEvidence,
    ApprovalSigningKey, ApprovalSource, ApprovalTargetView, PlaybookApprovalEvidenceReader,
    Progress, RunApproval, Standing, StoredRun, APPROVE, BUTTON_OPEN_CASE, OPEN_CASE,
};
use crate::record_channels::live::{blocks_of, content_hash, find};
use crate::record_channels::post::appended_blocks_drawn_in;
use crate::record_channels::record::channels_of;
use crate::record_channels::RecordChannels;
use crate::slack::SlackClient;
use crate::teams::MicrosoftTeamsClient;
use crate::workspace_bot_posts::{
    slack_blocks_of, teams_card_of, PostBlock, PostButton, WorkspaceBotPosts,
};
use crate::workspace_broken_state::BrokenNotice;
use crate::workspace_connection::{matrix_credentials, mattermost_credentials};
use crate::workspace_user_groups::teams::TeamsAppCredentials;
use crate::{workspace_message_time, workspace_people};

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

/// Decrypted workspace project authentication row loaded from `WorkspaceProjectAuthToken`.
#[derive(Debug, Clone)]
pub struct DecryptedWorkspaceAuth {
    pub workspace_type: WorkspaceType,
    pub workspace_project_id: String,
    pub auth_token: String,
    pub misc_data: Value,
}

impl DecryptedWorkspaceAuth {
    /// Service URL for Microsoft Teams Bot Framework proactive posts.
    pub fn teams_service_url(&self) -> Option<String> {
        self.misc_data
            .get("serviceUrl")
            .or_else(|| self.misc_data.get("service_url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// Mattermost server URL & bot token parsed from `authToken` JSON or `miscData`.
    pub fn mattermost_credentials(&self) -> Option<(String, String, Option<String>)> {
        mattermost_credentials(&self.auth_token, &self.misc_data)
    }

    /// Matrix homeserver URL & access token parsed from `authToken` / `miscData`.
    pub fn matrix_credentials(&self) -> Option<(String, String)> {
        matrix_credentials(&self.auth_token, &self.misc_data)
    }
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
    /// Tracks coalesced background refreshes of `OnCallDutyPolicyExecutionLog` live messages:
    /// value is `true` when another refresh was requested while one was in flight.
    on_call_refresh_state: Arc<Mutex<HashMap<String, bool>>>,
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
            on_call_refresh_state: Arc::default(),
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

    /// A playbook step's approval as its message says it now, for each chat
    /// (`WorkspaceSecurityPlaybookApproval.getMessage`): where it stands - waiting, approved and
    /// how the step went, rejected, or no longer waiting - what the step does and to what, and,
    /// while it waits, the decision buttons, signed. `None` for a run, step or case that is not
    /// there.
    async fn playbook_approval_message(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        step_index: u32,
    ) -> Option<PlaybookApprovalMessage> {
        let row = sqlx::query(
            r#"SELECT "securityCaseId", "securityPlaybookId", "securityAutomaticResponsePolicyId",
                      "trigger", "status", "steps", "stepResults", "triggeredByUserId",
                      "playbookName"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.records.pool)
        .await
        .ok()??;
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
        let approval = read_run_approval(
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
        )?;
        let case = sqlx::query(
            r#"SELECT "caseNumberWithPrefix", "title", "entities" FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(approval.round.security_case_id)
        .bind(project_id)
        .fetch_optional(&self.records.pool)
        .await
        .ok()??;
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

        let headline = self
            .approval_headline(&approval, &case_number, &case_title, &case_url)
            .await;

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

        let (target_lines, email_targets, email_left_alone) =
            self.approval_targets(&approval.targets).await;

        let action_line = word_action_markdown(&approval.action, connection_name.as_deref());
        let action_section = if target_lines.is_empty() {
            action_line
        } else {
            format!("{action_line}\n{}", target_lines.join("\n"))
        };

        let source = self.approval_source(project_id, &approval).await;
        let source_section = word_source_markdown(&source);

        let acts_on = acts_on_entities(&approval.action);
        let evidence = self
            .approval_evidence(project_id, &approval, case_entities.as_ref(), acts_on)
            .await;

        let evidence_lines = word_evidence_markdown(&evidence);
        let email_evidence = word_evidence_text(&evidence);
        let undo_action = acts_on.then(|| undo_action_of(&approval.action)).flatten();
        let undo_section = word_undo_markdown(undo_action);
        let email_action = word_action_text(&approval.action, connection_name.as_deref());
        let email_undo = word_undo_text(undo_action);

        let mut sections = vec![headline, action_section, source_section];
        if !evidence_lines.is_empty() {
            sections.push(
                evidence_lines
                    .into_iter()
                    .map(|line| format!("• {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        sections.push(undo_section);

        let proposed_count = approval.proposed().len();
        let is_waiting = approval.standing == Standing::Waiting;
        let decisions = match (self.approval_signing_key.get(), is_waiting) {
            (Some(key), true) => decision_buttons(&approval.round, proposed_count, key),
            _ => Vec::new(),
        };
        let note = (!decisions.is_empty()).then(|| {
            if proposed_count > 1 {
                "Approve runs this step now, as you. Approve Some lets you leave some out. Reject ends the run.".to_owned()
            } else {
                "Approve runs this step now, as you. Reject ends the run.".to_owned()
            }
        });
        let notification_text = format!("Approval needed on {case_number}: {case_title}");
        Some(PlaybookApprovalMessage {
            sections,
            note,
            is_waiting,
            decisions,
            case_id: approval.round.security_case_id,
            case_url: case_url.clone(),
            notification_text,
            email: PlaybookApprovalEmailEvidence {
                action: email_action,
                targets: email_targets,
                left_alone: email_left_alone,
                evidence: email_evidence,
                undo: email_undo,
                approval_url: case_url,
            },
        })
    }

    async fn approval_headline(
        &self,
        approval: &RunApproval,
        case_number: &str,
        case_title: &str,
        case_url: &str,
    ) -> String {
        let decided = |kind: &str, decided_by: Option<Uuid>, decided_at: Option<DateTime<Utc>>| {
            (
                kind.to_owned(),
                decided_by,
                decided_at.unwrap_or_else(Utc::now),
            )
        };
        let decision = match &approval.standing {
            Standing::Approved {
                decided_by,
                decided_at,
                ..
            } => Some(decided("Approved", *decided_by, *decided_at)),
            Standing::Rejected {
                decided_by,
                decided_at,
            } => Some(decided("Rejected", *decided_by, *decided_at)),
            _ => None,
        };
        let person = match decision.as_ref().and_then(|(_, by, _)| *by) {
            Some(user_id) => self.person_name(user_id).await,
            None => String::new(),
        };
        let by = |at: DateTime<Utc>| {
            let time = workspace_message_time::time(at).to_string();
            if person.is_empty() {
                format!("at {time}")
            } else {
                FeedMarkdown::builder()
                    .lit("by ")
                    .text(&person)
                    .lit(" at ")
                    .lit(&time)
                    .build()
                    .to_string()
            }
        };
        match &approval.standing {
            Standing::Waiting => {
                let case_link = FeedMarkdown::link(MarkdownArg::Text(case_number), case_url);
                FeedMarkdown::builder()
                    .lit("⏸️ **Approval needed on ")
                    .markdown(&case_link)
                    .lit(": ")
                    .text(case_title)
                    .lit("**")
                    .build()
                    .to_string()
            }
            Standing::Approved { progress, .. } => {
                let at = decision.as_ref().map_or_else(Utc::now, |(_, _, at)| *at);
                let progress = match progress {
                    Progress::Running => "Running now.".to_owned(),
                    Progress::Done { completed_at } => format!(
                        "Done at {}.",
                        workspace_message_time::time(completed_at.unwrap_or(at))
                    ),
                    Progress::Failed {
                        completed_at,
                        error,
                    } => FeedMarkdown::builder()
                        .lit("Failed at ")
                        .markdown(&workspace_message_time::time(completed_at.unwrap_or(at)))
                        .lit(": ")
                        .text(error)
                        .build()
                        .to_string(),
                    Progress::CancelledBeforeRun => {
                        "The run was cancelled before this step ran.".to_owned()
                    }
                    Progress::StoppedBeforeRun => {
                        "The run stopped before this step ran.".to_owned()
                    }
                };
                format!("✅ **Approved {}** {progress}", by(at))
            }
            Standing::Rejected { .. } => {
                let at = decision.as_ref().map_or_else(Utc::now, |(_, _, at)| *at);
                format!("❌ **Rejected {}. Nothing was done.**", by(at))
            }
            Standing::NoLongerWaiting {
                is_run_cancelled: true,
            } => "⏹️ **No longer waiting for approval: the run was cancelled.**".to_owned(),
            Standing::NoLongerWaiting { .. } => "⏹️ **No longer waiting for approval.**".to_owned(),
        }
    }

    /// Formats every approval target (with reason / state / protectedBy / detail / undoneBy)
    /// into markdown chat bullets plus plain-text email target and left-alone lists.
    async fn approval_targets(&self, targets: &[Value]) -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut target_lines = Vec::with_capacity(targets.len());
        let mut email_targets = Vec::new();
        let mut email_left_alone = Vec::new();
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
            let is_protected = state == "Protected";
            let view = ApprovalTargetView {
                value: text_field("value"),
                reason: text_field("reason"),
                state,
                detail: opt_field("detail"),
                protected_by: opt_field("protectedBy"),
                undone_by_name,
                undone_at,
            };
            if view.value.is_empty() {
                continue;
            }
            let formatted =
                word_target_markdown(&view, &|at| workspace_message_time::time(at).to_string());
            target_lines.push(format!("• {formatted}"));
            let plain = word_target_text(&view, &|at| at.format("%Y-%m-%d %H:%M UTC").to_string());
            if is_protected {
                email_left_alone.push(plain);
            } else {
                email_targets.push(plain);
            }
        }
        (target_lines, email_targets, email_left_alone)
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

    /// Evidence lines (`SecurityPlaybookApprovalReader.getEvidence`).
    async fn approval_evidence(
        &self,
        project_id: Uuid,
        approval: &RunApproval,
        case_entities: Option<&Value>,
        acts_on: bool,
    ) -> Vec<ApprovalEvidence> {
        const EVIDENCE_DETECTIONS_LIMIT: i64 = 100;
        const EVIDENCE_VALUES_LIMIT: usize = 10;

        let mut evidence = Vec::new();
        if let Ok(det_rows) = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "matchedEvents" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(approval.round.security_case_id)
        .bind(EVIDENCE_DETECTIONS_LIMIT)
        .fetch_all(&self.records.pool)
        .await
        {
            let (mut rejected, mut reached_app, mut errored, mut reached_database) =
                (0_u64, 0_u64, 0_u64, 0_u64);
            for matched in det_rows.into_iter().flatten() {
                if let Some(outcomes) = matched.get("outcomes").and_then(Value::as_object) {
                    let count_of = |key: &str| {
                        outcomes
                            .get(key)
                            .and_then(|v| {
                                v.as_u64()
                                    .or_else(|| {
                                        v.as_i64().map(|n| u64::try_from(n.max(0)).unwrap_or(0))
                                    })
                                    .or_else(|| {
                                        v.as_f64().map(|f| {
                                            #[allow(
                                                clippy::cast_possible_truncation,
                                                clippy::cast_sign_loss
                                            )]
                                            {
                                                if f.is_finite() && f > 0.0 {
                                                    f.trunc() as u64
                                                } else {
                                                    0
                                                }
                                            }
                                        })
                                    })
                            })
                            .unwrap_or(0)
                    };
                    rejected += count_of(SecurityEventRequestOutcome::Rejected.as_str());
                    reached_app += count_of(SecurityEventRequestOutcome::ReachedApp.as_str());
                    errored += count_of(SecurityEventRequestOutcome::Errored.as_str());
                    reached_database +=
                        count_of(SecurityEventRequestOutcome::ReachedDatabase.as_str());
                }
            }
            if rejected + reached_app + errored + reached_database > 0 {
                evidence.push(ApprovalEvidence::Requests {
                    rejected,
                    reached_app,
                    errored,
                    reached_database,
                });
            }
        }

        if let Some(ref reader) = self.approval_evidence {
            let known_targets: HashSet<String> = approval
                .targets
                .iter()
                .filter(|t| t.get("reason").and_then(Value::as_str) == Some("Threat Intel"))
                .filter_map(|t| t.get("value").and_then(Value::as_str))
                .map(|v| v.trim().to_lowercase())
                .collect();
            let mut entity_values = Vec::new();
            let mut seen_entities = HashSet::new();
            if let Some(items) = case_entities.and_then(Value::as_array) {
                for item in items {
                    if let Some(val) = item.get("value").and_then(Value::as_str) {
                        let trimmed = val.trim();
                        let lower = trimmed.to_lowercase();
                        if !trimmed.is_empty()
                            && !known_targets.contains(&lower)
                            && seen_entities.insert(lower)
                        {
                            entity_values.push(trimmed.to_owned());
                        }
                    }
                }
            }
            if !entity_values.is_empty() {
                let matched_ti = reader
                    .threat_intel_values(project_id, &entity_values, EVIDENCE_VALUES_LIMIT)
                    .await;
                if !matched_ti.is_empty() {
                    evidence.push(ApprovalEvidence::ThreatIntel(matched_ti));
                }
            }
        }

        let acts_on_some = approval
            .targets
            .iter()
            .any(|t| t.get("state").and_then(Value::as_str) != Some("Protected"));
        if acts_on && acts_on_some {
            evidence.push(ApprovalEvidence::NotProtected);
        }

        if approval.action == "Block Address" {
            if let Some(ref reader) = self.approval_evidence {
                let proposed_vals: Vec<String> =
                    approval.proposed().into_iter().map(str::to_owned).collect();
                if !proposed_vals.is_empty() {
                    let not_own = reader
                        .not_own_addresses(project_id, &proposed_vals, EVIDENCE_VALUES_LIMIT)
                        .await;
                    if !not_own.is_empty() {
                        evidence.push(ApprovalEvidence::NotOwnAddress(not_own));
                    }
                }
            }
        }

        evidence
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

    /// Overrides what tells a project's owners and admins that its connection stopped taking
    /// posts: the mail service, and the Dashboard the email links to.
    #[must_use]
    pub fn with_broken_notice(mut self, notice: BrokenNotice) -> Self {
        self.records.posts = self.records.posts.with_broken_notice(notice);
        self
    }

    /// How long a record's changes settle before its channels' topic follows them: five seconds,
    /// so several edits are one update of the topic.
    #[must_use]
    pub fn with_topic_settle_time(mut self, settle: Duration) -> Self {
        self.records = self.records.with_settle_time(settle);
        self
    }

    /// Loads all active `WorkspaceProjectAuthToken` rows for `project_id` with decrypted tokens.
    pub async fn load_project_workspace_auths(
        &self,
        project_id: &str,
    ) -> Vec<DecryptedWorkspaceAuth> {
        let Some(table) = find_table("WorkspaceProjectAuthToken") else {
            return Vec::new();
        };
        let mut query = Map::new();
        query.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
        let found = self
            .records
            .service
            .find_by(
                table,
                query,
                None,
                None,
                0,
                50,
                &InteractionProps::root(),
                false,
            )
            .await;
        let Ok(found) = found else {
            return Vec::new();
        };
        found
            .rows
            .iter()
            .filter_map(|row| {
                Some(DecryptedWorkspaceAuth {
                    workspace_type: WorkspaceType::from_value(&row_str(row, "workspaceType")?)?,
                    workspace_project_id: row_str(row, "workspaceProjectId").unwrap_or_default(),
                    auth_token: row_str(row, "authToken")?,
                    misc_data: row.get("miscData").cloned().unwrap_or(Value::Null),
                })
            })
            .collect()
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
        if channels.is_empty() {
            return Vec::new();
        }
        let auths = self.load_project_workspace_auths(project_id).await;
        let mut messages = Vec::new();
        for channel in &channels {
            let Some(auth) = auths
                .iter()
                .find(|auth| auth.workspace_type == channel.workspace_type)
            else {
                continue;
            };
            let read = match (channel.workspace_type, channel.team_id.as_deref()) {
                (WorkspaceType::Slack, _) => self
                    .records
                    .posts
                    .slack_client()
                    .channel_messages(&auth.auth_token, &channel.id, limit, oldest)
                    .await
                    .map_err(|error| error.to_string()),
                (WorkspaceType::MicrosoftTeams, Some(team_id)) => {
                    let token = self.teams_graph_token(auth).await;
                    self.records
                        .posts
                        .teams_client()
                        .channel_messages(&token, team_id, &channel.id, limit, oldest)
                        .await
                        .map_err(|error| error.to_string())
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

    /// The token Microsoft Graph is read with for a project's Microsoft Teams: one for its
    /// tenant with the app's credentials, else the connection's own (`getValidAccessToken`).
    async fn teams_graph_token(&self, auth: &DecryptedWorkspaceAuth) -> String {
        let set = |name: &str| std::env::var(name).ok().filter(|s| !s.trim().is_empty());
        let tenant_id = auth.workspace_project_id.trim();
        if let (Some(client_id), Some(client_secret), false) = (
            set("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            set("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
            tenant_id.is_empty(),
        ) {
            if let Ok(token) = self
                .records
                .posts
                .teams_client()
                .get_graph_access_token(tenant_id, &client_id, &client_secret)
                .await
            {
                return token;
            }
        }
        auth.auth_token.clone()
    }

    /// The bot's token for a project's Microsoft Teams: one from Entra ID with
    /// the app's credentials, else the connection's own.
    pub async fn teams_bot_token(&self, auth: &DecryptedWorkspaceAuth) -> Option<String> {
        let setting = |name: &str| {
            std::env::var(name)
                .ok()
                .filter(|value| !value.trim().is_empty())
        };
        let tenant_id = setting("MICROSOFT_TEAMS_APP_TENANT_ID")
            .or_else(|| {
                (!auth.workspace_project_id.trim().is_empty())
                    .then(|| auth.workspace_project_id.clone())
            })
            .unwrap_or_else(|| "botframework.com".to_owned());
        if let (Some(client_id), Some(client_secret)) = (
            setting("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            setting("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
        ) {
            if let Ok(token) = self
                .records
                .posts
                .teams_client()
                .get_bot_access_token(&tenant_id, &client_id, &client_secret)
                .await
            {
                return Some(token);
            }
        }
        (!auth.auth_token.trim().is_empty()).then(|| auth.auth_token.clone())
    }

    /// Who an on-call policy run paged and what became of it, in the channels of the record it is
    /// about: posted once, then edited as the run goes.
    async fn refresh_on_call_run(&self, execution_log_id: &str) -> Result<(), sqlx::Error> {
        let pool = &self.records.pool;
        let Ok(run_id) = Uuid::try_parse(execution_log_id) else {
            return Ok(());
        };
        let run = sqlx::query(
            r#"SELECT "projectId", "status"::text AS "status", "statusMessage",
                      "triggeredByIncidentId", "triggeredByAlertId",
                      "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
               FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
        let Some(run) = run else {
            return Ok(());
        };
        let project_id = run.try_get::<Uuid, _>("projectId")?.to_string();
        let mut record = None;
        for (column, event_type) in [
            ("triggeredByIncidentId", WorkspaceEventType::Incident),
            ("triggeredByAlertId", WorkspaceEventType::Alert),
            (
                "triggeredByIncidentEpisodeId",
                WorkspaceEventType::IncidentEpisode,
            ),
            (
                "triggeredByAlertEpisodeId",
                WorkspaceEventType::AlertEpisode,
            ),
        ] {
            if let Some(id) = run.try_get::<Option<Uuid>, _>(column)? {
                record = Some(WorkspaceRecord::new(
                    &project_id,
                    event_type,
                    id.to_string(),
                ));
                break;
            }
        }
        let Some(record) = record else {
            return Ok(());
        };
        let paged: Vec<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            r#"SELECT "userId", "status"::text FROM "UserOnCallLog"
               WHERE "onCallDutyPolicyExecutionLogId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" LIMIT 25"#,
        )
        .bind(run_id)
        .fetch_all(pool)
        .await?;
        let status: Option<String> = run.try_get("status")?;
        let mut lines = vec![FeedMarkdown::template(
            &["**On-Call Policy Run** — Status: **", "**"],
            &[MarkdownArg::Text(status.as_deref().unwrap_or("Executing"))],
        )
        .into_string()];
        let said: Option<String> = run.try_get("statusMessage")?;
        if let Some(said) = said.filter(|said| !said.trim().is_empty()) {
            lines.push(
                FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(said.trim())]).into_string(),
            );
        }
        for (user_id, status) in paged {
            let user_id = user_id.map(|id| id.to_string()).unwrap_or_default();
            let name = user_text(&self.records.service, &user_id, Some(&project_id))
                .await
                .ok()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string());
            lines.push(
                FeedMarkdown::template(
                    &["- ", ": ", ""],
                    &[
                        MarkdownArg::Text(&name),
                        MarkdownArg::Text(status.as_deref().unwrap_or("Notified")),
                    ],
                )
                .into_string(),
            );
        }
        let blocks = [PostBlock::Markdown(lines.join("\n"))];
        let key = format!("on-call-run:{run_id}");
        if self
            .records
            .update_everywhere(&project_id, &key, &blocks)
            .await?
            == 0
        {
            self.records
                .post_everywhere(&record, &[WorkspaceUpdateKind::Paging], &blocks, &key)
                .await;
        }
        Ok(())
    }
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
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
        if !record.event_type.has_record_channels() {
            return WorkspaceChannelsCreated::default();
        }
        self.records.open(record, name, is_private).await
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        match self.records.read(record).await {
            Some(reads) => self.records.open_for_rules_that_now_match(&reads).await,
            None => Vec::new(),
        }
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        if !members.is_empty() {
            self.records.note_not_added(record, members).await;
        }
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.records.post_message(message).await
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.records
            .post_held_messages(record)
            .await
            .map_err(|error| error.to_string())
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.records.post_messages_together(messages).await;
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        let mut workspaces = Vec::new();
        for auth in self.load_project_workspace_auths(project_id).await {
            if !workspaces.contains(&auth.workspace_type) {
                workspaces.push(auth.workspace_type);
            }
        }
        workspaces
    }

    async fn account_in_workspace(
        &self,
        project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        // Only Slack is asked what it calls somebody, with the project's token.
        let auth_token = if workspace_type == WorkspaceType::Slack {
            self.load_project_workspace_auths(project_id)
                .await
                .into_iter()
                .find(|auth| auth.workspace_type == workspace_type)?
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

    fn refresh_on_call_policy_run_message(&self, execution_log_id: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let key = execution_log_id.to_owned();
        {
            let mut state = self.on_call_refresh_state.lock();
            if let Some(pending_again) = state.get_mut(&key) {
                *pending_again = true;
                return;
            }
            state.insert(key.clone(), false);
        }
        let engine = self.clone();
        ou_runtime::requests::spawn_on(&runtime, async move {
            loop {
                if let Err(error) = engine.refresh_on_call_run(&key).await {
                    tracing::error!(
                        execution_log_id = %key,
                        error = %error,
                        "an on-call policy run's message could not be updated"
                    );
                }
                let mut state = engine.on_call_refresh_state.lock();
                if state.get(&key).copied().unwrap_or(false) {
                    state.insert(key.clone(), false);
                } else {
                    state.remove(&key);
                    break;
                }
            }
        });
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        let (Ok(project_id), Ok(run_id)) = (
            Uuid::try_parse(&approval.project_id),
            Uuid::try_parse(&approval.run_id),
        ) else {
            return 0;
        };
        let Some(message) = self
            .playbook_approval_message(project_id, run_id, approval.step_index)
            .await
        else {
            return 0;
        };
        let record = WorkspaceRecord::new(
            &approval.project_id,
            WorkspaceEventType::SecurityCase,
            message.case_id.to_string(),
        );
        self.records
            .post_everywhere(
                &record,
                &[WorkspaceUpdateKind::ApprovalRequested],
                &message.blocks(),
                &format!(
                    "{}{}",
                    playbook_approvals_key(&approval.run_id),
                    approval.step_index
                ),
            )
            .await
    }

    async fn render_playbook_approval(
        &self,
        approval: &PlaybookApproval,
    ) -> Option<PlaybookApprovalRendered> {
        let (Ok(project_id), Ok(run_id)) = (
            Uuid::try_parse(&approval.project_id),
            Uuid::try_parse(&approval.run_id),
        ) else {
            return None;
        };
        let message = self
            .playbook_approval_message(project_id, run_id, approval.step_index)
            .await?;
        let blocks = message.blocks();
        let message_key = format!(
            "{}{}",
            playbook_approvals_key(&approval.run_id),
            approval.step_index
        );
        Some(PlaybookApprovalRendered {
            email: message.email,
            dm: PlaybookApprovalDirectMessage {
                slack_blocks: slack_blocks_of(&blocks),
                teams_card: teams_card_of(&blocks),
                notification_text: message.notification_text,
                message_key,
                content_hash: content_hash(&blocks),
            },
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
        let connections = self.records.connections(project_id).await;
        for key in keys {
            let Some(step_index) = key
                .strip_prefix(prefix.as_str())
                .and_then(|index| index.parse::<u32>().ok())
            else {
                continue;
            };
            // A step that still waits says what it said: nothing is drawn again.
            let Some(message) = self
                .playbook_approval_message(pid, run_uuid, step_index)
                .await
                .filter(|message| !message.is_waiting)
            else {
                continue;
            };
            let blocks = message.blocks();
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
                if let Err(error) = self
                    .records
                    .update_kept(pid, connection, copy, &blocks, &copy.data)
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

    async fn start_video_calls_for_record(&self, record: &WorkspaceRecord) {
        self.records.start_video_calls_for_record(record).await;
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
        let connections = self.records.connections(project_id).await;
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
                .update_kept(pid, connection, copy, &full, &copy.data)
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

/// A playbook step's approval message, as [`LiveWorkspaceMessaging::playbook_approval_message`]
/// draws it.
struct PlaybookApprovalMessage {
    sections: Vec<String>,
    /// Context note below the buttons while the step still waits.
    note: Option<String>,
    /// Whether the step still waits: only then are there decision buttons.
    is_waiting: bool,
    /// Approve, Approve Some… and Reject, signed: `(title, action id, value)`.
    decisions: Vec<(&'static str, &'static str, String)>,
    /// The case the run is on.
    case_id: Uuid,
    /// The approval on the case in OneUptime.
    case_url: String,
    /// Notification preview text for Slack & Teams DMs.
    notification_text: String,
    /// Plain-text rows for the approval email.
    email: PlaybookApprovalEmailEvidence,
}

impl PlaybookApprovalMessage {
    /// What the message says, then its buttons (decisions + Open Case), then its context note.
    fn blocks(&self) -> Vec<PostBlock> {
        let mut out: Vec<PostBlock> = self
            .sections
            .iter()
            .map(|section| PostBlock::Markdown(section.clone()))
            .collect();
        let mut buttons: Vec<PostButton> = self
            .decisions
            .iter()
            .map(|(title, action_id, value)| PostButton {
                title: (*title).to_owned(),
                action_id: (*action_id).to_owned(),
                value: value.clone(),
                url: None,
                is_primary: *action_id == APPROVE,
            })
            .collect();
        buttons.push(PostButton {
            title: BUTTON_OPEN_CASE.to_owned(),
            action_id: OPEN_CASE.to_owned(),
            value: String::new(),
            url: Some(self.case_url.clone()),
            is_primary: false,
        });
        out.push(PostBlock::Buttons(buttons));
        if let Some(ref note) = self.note {
            out.push(PostBlock::Context(note.clone()));
        }
        out
    }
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
    use crate::playbook_approval::ApprovalRound;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use ou_db_pg::workspace_messaging::WorkspaceMessaging;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use serde_json::json;
    use tokio::net::TcpListener;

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
    async fn member_name_approval_headlines_targets_source_evidence_and_teams_tokens(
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
        let app = Router::new().fallback(any(|| async {
            (
                StatusCode::OK,
                Json(json!({ "access_token": "tok-123", "expires_in": 3600 })),
            )
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut teams =
            MicrosoftTeamsClient::new(crate::teams::MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(base.clone());
        teams.graph_origin_override = Some(base.clone());
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc))
            .with_teams_client(teams)
            .with_teams_app(TeamsAppCredentials {
                client_id: Some("cid".to_owned()),
                client_secret: Some("csec".to_owned()),
                tenant_id: Some("tenant-1".to_owned()),
            });
        let live = LiveWorkspaceMessaging {
            records: RecordChannels::new(pool.clone(), svc, posts, "https://app.test"),
            approval_signing_key: ApprovalSigningKey::default(),
            approval_evidence: Some(Arc::new(StubEvidenceReader)),
            on_call_refresh_state: Arc::default(),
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

        // approval_headline: Failed, CancelledBeforeRun, Rejected
        let h_fail = live
            .approval_headline(
                &make_approval(
                    Standing::Approved {
                        decided_by: Some(user_id),
                        decided_at: Some(Utc::now()),
                        progress: Progress::Failed {
                            completed_at: Some(Utc::now()),
                            error: "WAF timeout".to_owned(),
                        },
                    },
                    None,
                ),
                "SC-1",
                "Suspicious IP",
                "https://app.test/case/1",
            )
            .await;
        assert!(h_fail.contains("Failed at"));
        assert!(h_fail.contains("WAF timeout"));

        let h_cancel = live
            .approval_headline(
                &make_approval(
                    Standing::Approved {
                        decided_by: None,
                        decided_at: None,
                        progress: Progress::CancelledBeforeRun,
                    },
                    None,
                ),
                "SC-1",
                "Suspicious IP",
                "https://app.test/case/1",
            )
            .await;
        assert!(h_cancel.contains("cancelled before this step ran"));

        let h_rej = live
            .approval_headline(
                &make_approval(
                    Standing::Rejected {
                        decided_by: Some(user_id),
                        decided_at: Some(Utc::now()),
                    },
                    None,
                ),
                "SC-1",
                "Suspicious IP",
                "https://app.test/case/1",
            )
            .await;
        assert!(h_rej.contains("Rejected by Dana"));

        // approval_targets with undoneByUserId (found + None)
        let app_obj = make_approval(Standing::Waiting, Some(Uuid::new_v4()));
        let (md_lines, _, _) = live.approval_targets(&app_obj.targets).await;
        assert_eq!(md_lines.len(), 2);

        // approval_source: started_by user missing from DB -> falls back to Manual Playbook
        let src = live.approval_source(project_id, &app_obj).await;
        assert!(matches!(src, ApprovalSource::Playbook { trigger, .. } if trigger == "Manual"));

        // approval_evidence: SecurityDetection outcomes (u64/f64/negative) + StubEvidenceReader with case_entities
        let case_entities = json!([
            { "value": "1.2.3.4" },
            { "value": "9.9.9.9" },
            { "value": "  " }
        ]);
        let ev = live
            .approval_evidence(project_id, &app_obj, Some(&case_entities), true)
            .await;
        assert!(ev.iter().any(|e| matches!(
            e,
            ApprovalEvidence::Requests {
                rejected: 4,
                reached_app: 2,
                ..
            }
        )));

        // Graph & Bot token acquisition helpers + invite_teams trait method
        let teams_auth = DecryptedWorkspaceAuth {
            workspace_type: WorkspaceType::MicrosoftTeams,
            workspace_project_id: "tenant-1".to_owned(),
            auth_token: "fallback-tok".to_owned(),
            misc_data: json!({ "tenantId": "tenant-1" }),
        };
        assert_eq!(live.teams_graph_token(&teams_auth).await, "fallback-tok");
        assert_eq!(
            live.teams_bot_token(&teams_auth).await.as_deref(),
            Some("fallback-tok")
        );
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

        srv.abort();
        Ok(())
    }
}
