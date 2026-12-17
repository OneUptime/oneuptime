//! Live PostgreSQL-backed [`WorkspaceMessaging`] engine (`#14450`) and workspace
//! background job helpers:
//! - Record channel creation, topic refresh, announcement card updates, member invites,
//!   and archiving across Slack, Microsoft Teams, Mattermost, and Matrix.
//! - Live on-call policy run messages (`WorkspaceLiveMessage`) with coalesced refreshes.
//! - Security playbook approval messages and refreshes.
//! - On-call user group sync (`sync_workspace_user_group`), scheduled workspace summaries
//!   (`send_workspace_notification_summary`), Microsoft Teams reaction-note sync
//!   (`sync_microsoft_teams_reaction_notes`), and workspace app health checks.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceAccount, WorkspaceChannelNameSource,
    WorkspaceChannelsCreated, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMention,
    WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessageOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
    WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_http_kit::{trusting_process_roots, SsrfPolicy};
use ou_markdown::FeedMarkdown;
use parking_lot::Mutex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_members::{
    create_as_member, member_in_project, read_as_member, ChatRecordKind, ChatWorkspace,
};
use crate::custom_channel::webhook_ssrf_policy_from_process_env;
use crate::rules::{does_condition_value_match, ConditionType, ConditionValue};
use crate::slack::{
    build_slack_blocks, sanitize_slack_channel_name, SlackBlockInput, SlackButton, SlackClient,
};
use crate::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsCardButton};
use crate::handlebars::is_js_space;
use crate::playbook_approval::{
    decision_buttons, read_run_approval, ApprovalSigningKey, Progress, Standing, StoredRun,
    APPROVE, BUTTON_OPEN_CASE, OPEN_CASE,
};
use crate::workspace_people::without_mentions;
use crate::{mattermost_text, workspace_message_time, workspace_people};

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
        let parsed_token = serde_json::from_str::<Value>(&self.auth_token).ok();
        let server_url = parsed_token
            .as_ref()
            .and_then(|v| v.get("serverUrl").and_then(Value::as_str))
            .or_else(|| self.misc_data.get("serverUrl").and_then(Value::as_str))
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())?;
        let token = parsed_token
            .as_ref()
            .and_then(|v| v.get("accessToken").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.auth_token.trim())
            .to_owned();
        if token.is_empty() {
            return None;
        }
        let team_id = parsed_token
            .as_ref()
            .and_then(|v| v.get("teamId").and_then(Value::as_str))
            .or_else(|| self.misc_data.get("teamId").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some((server_url, token, team_id))
    }

    /// Matrix homeserver URL & access token parsed from `authToken` / `miscData`.
    pub fn matrix_credentials(&self) -> Option<(String, String)> {
        let parsed_token = serde_json::from_str::<Value>(&self.auth_token).ok();
        let homeserver = parsed_token
            .as_ref()
            .and_then(|v| v.get("homeserverUrl").and_then(Value::as_str))
            .or_else(|| self.misc_data.get("homeserverUrl").and_then(Value::as_str))
            .or_else(|| self.misc_data.get("serverUrl").and_then(Value::as_str))
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())?;
        let token = parsed_token
            .as_ref()
            .and_then(|v| v.get("accessToken").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.auth_token.trim())
            .to_owned();
        if token.is_empty() {
            return None;
        }
        Some((homeserver, token))
    }
}

/// Live PostgreSQL-backed implementation of [`WorkspaceMessaging`].
#[derive(Clone)]
pub struct LiveWorkspaceMessaging {
    pool: PgPool,
    service: Arc<PgService>,
    slack: SlackClient,
    teams: MicrosoftTeamsClient,
    http: Client,
    ssrf_policy: SsrfPolicy,
    public_base_url: String,
    /// The installation's token signing key, which a playbook step's approval buttons are signed
    /// under: until it is known an approval's message carries Open Case only.
    approval_signing_key: ApprovalSigningKey,
    /// Tracks coalesced background refreshes of `OnCallDutyPolicyExecutionLog` live messages:
    /// value is `true` when another refresh was requested while one was in flight.
    on_call_refresh_state: Arc<Mutex<HashMap<String, bool>>>,
}

impl fmt::Debug for LiveWorkspaceMessaging {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveWorkspaceMessaging")
            .field("public_base_url", &self.public_base_url)
            .finish_non_exhaustive()
    }
}

impl LiveWorkspaceMessaging {
    /// Builds a live workspace messaging engine from a PostgreSQL pool and [`PgService`].
    pub fn new(pool: PgPool, service: Arc<PgService>, public_base_url: impl Into<String>) -> Self {
        let teams_cloud = std::env::var("MICROSOFT_TEAMS_CLOUD")
            .ok()
            .and_then(|v| MicrosoftTeamsCloud::parse(Some(&v)).ok())
            .unwrap_or(MicrosoftTeamsCloud::Commercial);
        let http = trusting_process_roots(Client::builder())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self {
            pool,
            service,
            slack: SlackClient::default(),
            teams: MicrosoftTeamsClient::new(teams_cloud, true),
            http,
            ssrf_policy: webhook_ssrf_policy_from_process_env(),
            public_base_url: public_base_url.into(),
            approval_signing_key: ApprovalSigningKey::default(),
            on_call_refresh_state: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Signs a playbook step's approval buttons under `key`, the installation's token signing key
    /// (`TokenSigningKey.get`), once it is known.
    pub fn with_approval_signing_key(mut self, key: ApprovalSigningKey) -> Self {
        self.approval_signing_key = key;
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
            r#"SELECT "securityCaseId", "status", "steps", "stepResults", "triggeredByUserId",
                      "playbookName"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()??;
        let status: String = row.try_get::<Option<String>, _>("status").ok().flatten().unwrap_or_default();
        let steps: Value = row.try_get::<Option<Value>, _>("steps").ok().flatten().unwrap_or(Value::Null);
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
                security_case_id: row.try_get::<Option<Uuid>, _>("securityCaseId").ok().flatten(),
                status: &status,
                steps: &steps,
                step_results: &results,
                started_by: row.try_get::<Option<Uuid>, _>("triggeredByUserId").ok().flatten(),
                playbook_name: &playbook_name,
            },
            step_index,
        )?;
        let case = sqlx::query(
            r#"SELECT "caseNumberWithPrefix", "title" FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(approval.round.security_case_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()??;
        let case_number: String = case
            .try_get::<Option<String>, _>("caseNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|number| !number.is_empty())
            .unwrap_or_else(|| "Case".to_owned());
        let case_title: String = case.try_get::<Option<String>, _>("title").ok().flatten().unwrap_or_default();

        let decided = |kind: &str, decided_by: Option<Uuid>, decided_at: Option<DateTime<Utc>>| {
            (kind.to_owned(), decided_by, decided_at.unwrap_or_else(Utc::now))
        };
        let decision = match &approval.standing {
            Standing::Approved { decided_by, decided_at, .. } => Some(decided("Approved", *decided_by, *decided_at)),
            Standing::Rejected { decided_by, decided_at } => Some(decided("Rejected", *decided_by, *decided_at)),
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
        let headline = match &approval.standing {
            Standing::Waiting => FeedMarkdown::builder()
                .lit("⏸️ **Approval needed on ")
                .text(&case_number)
                .lit(": ")
                .text(&case_title)
                .lit("**")
                .build()
                .to_string(),
            Standing::Approved { progress, .. } => {
                let at = decision.as_ref().map_or_else(Utc::now, |(_, _, at)| *at);
                let progress = match progress {
                    Progress::Running => "Running now.".to_owned(),
                    Progress::Done { completed_at } => format!(
                        "Done at {}.",
                        workspace_message_time::time(completed_at.unwrap_or(at))
                    ),
                    Progress::Failed { completed_at, error } => FeedMarkdown::builder()
                        .lit("Failed at ")
                        .markdown(&workspace_message_time::time(completed_at.unwrap_or(at)))
                        .lit(": ")
                        .text(error)
                        .build()
                        .to_string(),
                    Progress::CancelledBeforeRun => {
                        "The run was cancelled before this step ran.".to_owned()
                    }
                    Progress::StoppedBeforeRun => "The run stopped before this step ran.".to_owned(),
                };
                format!("✅ **Approved {}** {progress}", by(at))
            }
            Standing::Rejected { .. } => {
                let at = decision.as_ref().map_or_else(Utc::now, |(_, _, at)| *at);
                format!("❌ **Rejected {}. Nothing was done.**", by(at))
            }
            Standing::NoLongerWaiting { is_run_cancelled: true } => {
                "⏹️ **No longer waiting for approval: the run was cancelled.**".to_owned()
            }
            Standing::NoLongerWaiting { .. } => "⏹️ **No longer waiting for approval.**".to_owned(),
        };

        let step_number = (approval.round.step_index + 1).to_string();
        let playbook = if approval.playbook_name.is_empty() { "Playbook" } else { approval.playbook_name.as_str() };
        let mut lines = vec![
            headline,
            String::new(),
            FeedMarkdown::builder()
                .lit("Step ")
                .text(&step_number)
                .lit(" of playbook **")
                .text(playbook)
                .lit("**: **")
                .text(&approval.action)
                .lit("**")
                .build()
                .to_string(),
        ];
        let proposed = approval.proposed();
        for target in &proposed {
            lines.push(format!("• {}", FeedMarkdown::code(target)));
        }
        let is_waiting = approval.standing == Standing::Waiting;
        let decisions = match (self.approval_signing_key.get(), is_waiting) {
            (Some(key), true) => decision_buttons(&approval.round, proposed.len(), key),
            _ => Vec::new(),
        };
        if !decisions.is_empty() {
            lines.push(String::new());
            lines.push(if proposed.len() > 1 {
                "Approve runs this step now, as you. Approve Some lets you leave some out. Reject ends the run.".to_owned()
            } else {
                "Approve runs this step now, as you. Reject ends the run.".to_owned()
            });
        }
        let base = self.public_base_url.trim_end_matches('/');
        Some(PlaybookApprovalMessage {
            markdown: lines.join("\n"),
            is_waiting,
            decisions,
            case_url: format!(
                "{base}/dashboard/{project_id}/security-events/cases/{}/playbook-runs",
                approval.round.security_case_id
            ),
        })
    }

    /// How a message names a member (`FeedPersonName.getMemberName`): their name, else the part
    /// of their address before the "@"; empty for nobody.
    async fn person_name(&self, user_id: Uuid) -> String {
        let row = sqlx::query(r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1"#)
            .bind(user_id)
            .fetch_optional(&self.pool)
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
    pub fn with_slack_client(mut self, slack: SlackClient) -> Self {
        self.slack = slack;
        self
    }

    /// Overrides the Microsoft Teams client.
    pub fn with_teams_client(mut self, teams: MicrosoftTeamsClient) -> Self {
        self.teams = teams;
        self
    }

    /// Overrides the SSRF policy (for Mattermost / Matrix tests).
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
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
        let Ok(found) = self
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
            .await
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for row in &found.rows {
            let Some(ws_str) = row_str(row, "workspaceType") else {
                continue;
            };
            let Some(workspace_type) = WorkspaceType::from_value(&ws_str) else {
                continue;
            };
            let Some(auth_token) = row_str(row, "authToken") else {
                continue;
            };
            let workspace_project_id = row_str(row, "workspaceProjectId").unwrap_or_default();
            let misc_data = row.get("miscData").cloned().unwrap_or(Value::Null);
            out.push(DecryptedWorkspaceAuth {
                workspace_type,
                workspace_project_id,
                auth_token,
                misc_data,
            });
        }
        out
    }

    /// Loads `WorkspaceNotificationRule` rows for `(project_id, event_type)`.
    async fn load_rules(
        &self,
        project_id: &str,
        event_type: WorkspaceEventType,
    ) -> Vec<LoadedWorkspaceRule> {
        let Ok(pid) = Uuid::try_parse(project_id) else {
            return Vec::new();
        };
        let rows = sqlx::query(
            r#"
            SELECT "_id", "workspaceType", "notificationRule"
            FROM "WorkspaceNotificationRule"
            WHERE "projectId" = $1
              AND "eventType" = $2
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            "#,
        )
        .bind(pid)
        .bind(event_type.as_str())
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        rows.into_iter()
            .filter_map(|r| {
                let id = r.get::<Uuid, _>("_id").to_string();
                let ws_str: String = r.get("workspaceType");
                let workspace_type = WorkspaceType::from_value(&ws_str)?;
                let rule_json: Value = r
                    .try_get::<Option<Value>, _>("notificationRule")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null);
                Some(LoadedWorkspaceRule {
                    id,
                    workspace_type,
                    rule: rule_json,
                })
            })
            .collect()
    }

    /// What the SLO a message is about holds for its rules' conditions, read as it is now
    /// (`getValuesBasedOnNotificationFor` of an SLO): its name, itself, its labels and - when
    /// a rule asks - its owners, and what moved as the message says. `None` for an SLO that
    /// is not there, of which nothing is posted, as Node refuses it.
    async fn load_slo_condition_values(
        &self,
        record: &WorkspaceRecord,
        rules: &[LoadedWorkspaceRule],
    ) -> Option<SloConditionValues> {
        let id = Uuid::try_parse(&record.id).ok()?;
        let project_id = Uuid::try_parse(&record.project_id).ok()?;
        let name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "ServiceLevelObjective"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()??;
        let label_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT sl."labelId" FROM "ServiceLevelObjectiveLabel" sl
               JOIN "Label" l ON l."_id" = sl."labelId" AND l."deletedAt" IS NULL
               WHERE sl."serviceLevelObjectiveId" = $1"#,
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let asks_owners = rules.iter().any(|loaded| {
            loaded
                .rule
                .get("filters")
                .and_then(Value::as_array)
                .is_some_and(|filters| {
                    filters
                        .iter()
                        .any(|f| f.get("checkOn").and_then(Value::as_str) == Some("SLO Owner"))
                })
        });
        let owner_ids: Vec<Uuid> = if asks_owners {
            sqlx::query_scalar(
                r#"SELECT "userId" FROM "ServiceLevelObjectiveOwnerUser"
                   WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL
                   UNION ALL
                   SELECT "teamId" FROM "ServiceLevelObjectiveOwnerTeam"
                   WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        Some(SloConditionValues {
            name: name.unwrap_or_default(),
            slo_ids: vec![record.id.clone()],
            label_ids: label_ids.iter().map(Uuid::to_string).collect(),
            owner_ids: owner_ids.iter().map(Uuid::to_string).collect(),
            policy_changes: record.slo_changes.policy_changes.clone(),
            status_change: record.slo_changes.status_change.iter().cloned().collect(),
        })
    }

    /// Loads a lightweight snapshot of the target record from Postgres for rule matching,
    /// card building, channel naming, and topic refresh.
    async fn load_record_snapshot(&self, record: &WorkspaceRecord) -> Option<RecordSnapshot> {
        let Ok(id) = Uuid::try_parse(&record.id) else {
            return None;
        };
        let Ok(pid) = Uuid::try_parse(&record.project_id) else {
            return None;
        };
        match record.event_type {
            WorkspaceEventType::Incident => {
                let row = sqlx::query(
                    r#"
                    SELECT i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                           i."currentIncidentStateId", i."incidentSeverityId", i."isPrivate",
                           i."postUpdatesToWorkspaceChannels",
                           s."name" AS "stateName", sev."name" AS "severityName"
                    FROM "Incident" i
                    LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                    LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
                    WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                    "#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "Incident",
                    title: row.try_get("title").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: row
                        .try_get::<Option<i32>, _>("incidentNumber")
                        .ok()
                        .flatten()
                        .map(i64::from),
                    number_with_prefix: row.try_get("incidentNumberWithPrefix").ok().flatten(),
                    state_id: row
                        .try_get::<Option<Uuid>, _>("currentIncidentStateId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    state_name: row.try_get("stateName").ok().flatten(),
                    severity_id: row
                        .try_get::<Option<Uuid>, _>("incidentSeverityId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    severity_name: row.try_get("severityName").ok().flatten(),
                    is_private: row
                        .try_get::<Option<bool>, _>("isPrivate")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::Alert => {
                let row = sqlx::query(
                    r#"
                    SELECT a."title", a."description", a."alertNumber", a."alertNumberWithPrefix",
                           a."currentAlertStateId", a."alertSeverityId", a."isPrivate",
                           a."postUpdatesToWorkspaceChannels",
                           s."name" AS "stateName", sev."name" AS "severityName"
                    FROM "Alert" a
                    LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
                    LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId"
                    WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                    "#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "Alert",
                    title: row.try_get("title").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: row
                        .try_get::<Option<i32>, _>("alertNumber")
                        .ok()
                        .flatten()
                        .map(i64::from),
                    number_with_prefix: row.try_get("alertNumberWithPrefix").ok().flatten(),
                    state_id: row
                        .try_get::<Option<Uuid>, _>("currentAlertStateId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    state_name: row.try_get("stateName").ok().flatten(),
                    severity_id: row
                        .try_get::<Option<Uuid>, _>("alertSeverityId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    severity_name: row.try_get("severityName").ok().flatten(),
                    is_private: row
                        .try_get::<Option<bool>, _>("isPrivate")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::IncidentEpisode => {
                let row = sqlx::query(
                    r#"
                    SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                           e."currentIncidentStateId", e."incidentSeverityId", e."isPrivate",
                           e."postUpdatesToWorkspaceChannels",
                           s."name" AS "stateName", sev."name" AS "severityName"
                    FROM "IncidentEpisode" e
                    LEFT JOIN "IncidentState" s ON s."_id" = e."currentIncidentStateId"
                    LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId"
                    WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL
                    "#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "IncidentEpisode",
                    title: row.try_get("title").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: row
                        .try_get::<Option<i32>, _>("episodeNumber")
                        .ok()
                        .flatten()
                        .map(i64::from),
                    number_with_prefix: row.try_get("episodeNumberWithPrefix").ok().flatten(),
                    state_id: row
                        .try_get::<Option<Uuid>, _>("currentIncidentStateId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    state_name: row.try_get("stateName").ok().flatten(),
                    severity_id: row
                        .try_get::<Option<Uuid>, _>("incidentSeverityId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    severity_name: row.try_get("severityName").ok().flatten(),
                    is_private: row
                        .try_get::<Option<bool>, _>("isPrivate")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::AlertEpisode => {
                let row = sqlx::query(
                    r#"
                    SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                           e."currentAlertStateId", e."alertSeverityId", e."isPrivate",
                           e."postUpdatesToWorkspaceChannels",
                           s."name" AS "stateName", sev."name" AS "severityName"
                    FROM "AlertEpisode" e
                    LEFT JOIN "AlertState" s ON s."_id" = e."currentAlertStateId"
                    LEFT JOIN "AlertSeverity" sev ON sev."_id" = e."alertSeverityId"
                    WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL
                    "#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "AlertEpisode",
                    title: row.try_get("title").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: row
                        .try_get::<Option<i32>, _>("episodeNumber")
                        .ok()
                        .flatten()
                        .map(i64::from),
                    number_with_prefix: row.try_get("episodeNumberWithPrefix").ok().flatten(),
                    state_id: row
                        .try_get::<Option<Uuid>, _>("currentAlertStateId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    state_name: row.try_get("stateName").ok().flatten(),
                    severity_id: row
                        .try_get::<Option<Uuid>, _>("alertSeverityId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    severity_name: row.try_get("severityName").ok().flatten(),
                    is_private: row
                        .try_get::<Option<bool>, _>("isPrivate")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::ScheduledMaintenance => {
                let row = sqlx::query(
                    r#"
                    SELECT m."title", m."description", m."scheduledMaintenanceNumber",
                           m."scheduledMaintenanceNumberWithPrefix",
                           m."currentScheduledMaintenanceStateId",
                           m."postUpdatesToWorkspaceChannels",
                           s."name" AS "stateName"
                    FROM "ScheduledMaintenance" m
                    LEFT JOIN "ScheduledMaintenanceState" s ON s."_id" = m."currentScheduledMaintenanceStateId"
                    WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL
                    "#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "ScheduledMaintenance",
                    title: row.try_get("title").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: row
                        .try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
                        .ok()
                        .flatten()
                        .map(i64::from),
                    number_with_prefix: row
                        .try_get("scheduledMaintenanceNumberWithPrefix")
                        .ok()
                        .flatten(),
                    state_id: row
                        .try_get::<Option<Uuid>, _>("currentScheduledMaintenanceStateId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string()),
                    state_name: row.try_get("stateName").ok().flatten(),
                    severity_id: None,
                    severity_name: None,
                    is_private: false,
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::Monitor => {
                let row = sqlx::query(
                    r#"SELECT "name", "description", "postUpdatesToWorkspaceChannels" FROM "Monitor" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "Monitor",
                    title: row.try_get("name").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: None,
                    number_with_prefix: None,
                    state_id: None,
                    state_name: None,
                    severity_id: None,
                    severity_name: None,
                    is_private: false,
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::OnCallDutyPolicy => {
                let row = sqlx::query(
                    r#"SELECT "name", "description", "postUpdatesToWorkspaceChannels" FROM "OnCallDutyPolicy" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "OnCallDutyPolicy",
                    title: row.try_get("name").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: None,
                    number_with_prefix: None,
                    state_id: None,
                    state_name: None,
                    severity_id: None,
                    severity_name: None,
                    is_private: false,
                    existing_channels: parse_record_channels(
                        row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                            .ok()
                            .flatten()
                            .as_ref(),
                    ),
                })
            }
            WorkspaceEventType::SecurityCase => {
                let row = sqlx::query(
                    r#"SELECT "title", "description", "caseNumber", "caseNumberWithPrefix" FROM "SecurityCase" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .ok()??;
                Some(RecordSnapshot {
                    table: "SecurityCase",
                    title: row.try_get("title").ok().flatten().unwrap_or_default(),
                    description: row
                        .try_get("description")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    number: row
                        .try_get::<Option<i32>, _>("caseNumber")
                        .ok()
                        .flatten()
                        .map(i64::from),
                    number_with_prefix: row.try_get("caseNumberWithPrefix").ok().flatten(),
                    state_id: None,
                    state_name: None,
                    severity_id: None,
                    severity_name: None,
                    is_private: false,
                    existing_channels: Vec::new(),
                })
            }
            WorkspaceEventType::SecurityHunt | WorkspaceEventType::ServiceLevelObjective => {
                Some(RecordSnapshot {
                    table: if record.event_type == WorkspaceEventType::SecurityHunt {
                        "SecurityHunt"
                    } else {
                        "ServiceLevelObjective"
                    },
                    title: record.event_type.as_str().to_owned(),
                    description: String::new(),
                    number: None,
                    number_with_prefix: None,
                    state_id: None,
                    state_name: None,
                    severity_id: None,
                    severity_name: None,
                    is_private: false,
                    existing_channels: Vec::new(),
                })
            }
        }
    }

    async fn save_record_channels(
        &self,
        record: &WorkspaceRecord,
        channels: &[WorkspaceRecordChannel],
    ) {
        if !record.event_type.has_record_channels() {
            return;
        }
        let Ok(id) = Uuid::try_parse(&record.id) else {
            return;
        };
        let sql = match record.event_type {
            WorkspaceEventType::Incident => {
                r#"UPDATE "Incident" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            WorkspaceEventType::Alert => {
                r#"UPDATE "Alert" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            WorkspaceEventType::IncidentEpisode => {
                r#"UPDATE "IncidentEpisode" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            WorkspaceEventType::AlertEpisode => {
                r#"UPDATE "AlertEpisode" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            WorkspaceEventType::ScheduledMaintenance => {
                r#"UPDATE "ScheduledMaintenance" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            WorkspaceEventType::Monitor => {
                r#"UPDATE "Monitor" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            WorkspaceEventType::OnCallDutyPolicy => {
                r#"UPDATE "OnCallDutyPolicy" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
            }
            _ => return,
        };
        let payload: Vec<Value> = channels
            .iter()
            .map(|c| {
                let mut m = Map::new();
                m.insert("workspaceType".to_owned(), json!(c.workspace_type.as_str()));
                m.insert("id".to_owned(), json!(c.id));
                m.insert("name".to_owned(), json!(c.name));
                if let Some(tid) = &c.team_id {
                    m.insert("teamId".to_owned(), json!(tid));
                }
                if !c.notification_rule_ids.is_empty() {
                    m.insert(
                        "notificationRuleIds".to_owned(),
                        json!(c.notification_rule_ids),
                    );
                }
                Value::Object(m)
            })
            .collect();
        let _ = sqlx::query(sql)
            .bind(id)
            .bind(Value::Array(payload))
            .execute(&self.pool)
            .await;
    }

    /// The people of `user_ids` who are members of the project - who accepted an invitation to one
    /// of its teams - in order (`ProjectMembership.getMemberUserIds`): a channel of the project is
    /// joined by nobody else. None when they cannot be read.
    async fn members_among(&self, project_id: &str, user_ids: &[String]) -> Vec<String> {
        let Ok(project_id) = Uuid::try_parse(project_id) else {
            return Vec::new();
        };
        let ids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
        let members: Vec<Uuid> = match sqlx::query_scalar(
            r#"
            SELECT DISTINCT "userId"
            FROM "TeamMember"
            WHERE "projectId" = $1
              AND "userId" = ANY($2)
              AND "hasAcceptedInvitation" = true
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        {
            Ok(members) => members,
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    error = %error,
                    "who of the people to invite to a record's channels is in the project could not be read; nobody is invited"
                );
                return Vec::new();
            }
        };
        ids.iter()
            .filter(|id| members.contains(id))
            .map(Uuid::to_string)
            .collect()
    }

    async fn resolve_workspace_user_ids(
        &self,
        project_id: &str,
        workspace_type: WorkspaceType,
        oneuptime_user_ids: &[String],
    ) -> (Vec<String>, Vec<String>) {
        let mut resolved = Vec::new();
        let mut missing = Vec::new();
        let Ok(pid) = Uuid::try_parse(project_id) else {
            return (resolved, oneuptime_user_ids.to_vec());
        };
        let mut uuids = Vec::new();
        for uid in oneuptime_user_ids {
            if let Ok(u) = Uuid::try_parse(uid) {
                uuids.push(u);
            }
        }
        if uuids.is_empty() {
            return (resolved, missing);
        }
        let rows = sqlx::query(
            r#"
            SELECT "userId", "workspaceUserId"
            FROM "WorkspaceUserAuthToken"
            WHERE "projectId" = $1
              AND "workspaceType" = $2
              AND "userId" = ANY($3)
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(pid)
        .bind(workspace_type.as_str())
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut map: HashMap<String, String> = HashMap::new();
        for r in rows {
            if let (Ok(u), Ok(Some(wuid))) = (
                r.try_get::<Uuid, _>("userId"),
                r.try_get::<Option<String>, _>("workspaceUserId"),
            ) {
                let trimmed = wuid.trim();
                if !trimmed.is_empty() {
                    map.insert(u.to_string(), trimmed.to_owned());
                }
            }
        }

        for uid in oneuptime_user_ids {
            if let Some(wuid) = map.get(uid) {
                if !resolved.contains(wuid) {
                    resolved.push(wuid.clone());
                }
            } else if !missing.contains(uid) {
                missing.push(uid.clone());
            }
        }
        (resolved, missing)
    }

    /// The bot's token for a project's Microsoft Teams: one from Entra ID with
    /// the app's credentials, else the connection's own.
    pub async fn teams_bot_token(&self, auth: &DecryptedWorkspaceAuth) -> Option<String> {
        self.resolve_teams_bot_token(auth).await
    }

    async fn resolve_teams_bot_token(&self, auth: &DecryptedWorkspaceAuth) -> Option<String> {
        let client_id = std::env::var("MICROSOFT_TEAMS_APP_CLIENT_ID")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let client_secret = std::env::var("MICROSOFT_TEAMS_APP_CLIENT_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let tenant_id = std::env::var("MICROSOFT_TEAMS_APP_TENANT_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                (!auth.workspace_project_id.trim().is_empty())
                    .then(|| auth.workspace_project_id.clone())
            })
            .unwrap_or_else(|| "botframework.com".to_owned());
        if let (Some(cid), Some(csec)) = (client_id, client_secret) {
            if let Ok(tok) = self
                .teams
                .get_bot_access_token(&tenant_id, &cid, &csec)
                .await
            {
                return Some(tok);
            }
        }
        (!auth.auth_token.trim().is_empty()).then(|| auth.auth_token.clone())
    }

    async fn create_channel_in_workspace(
        &self,
        auth: &DecryptedWorkspaceAuth,
        channel_name: &str,
        is_private: bool,
        team_id: Option<&str>,
    ) -> Option<WorkspaceRecordChannel> {
        match auth.workspace_type {
            WorkspaceType::Slack => {
                let info = self
                    .slack
                    .conversations_create(&auth.auth_token, channel_name, is_private)
                    .await
                    .ok()?;
                Some(WorkspaceRecordChannel::new(
                    WorkspaceType::Slack,
                    info.id,
                    info.name,
                ))
            }
            WorkspaceType::MicrosoftTeams => {
                let tid = team_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| auth.misc_data.get("teamId").and_then(Value::as_str))?;
                let (ch_id, created_name) = self
                    .teams
                    .create_team_channel(&auth.auth_token, tid, channel_name, None)
                    .await
                    .ok()?;
                let mut ch =
                    WorkspaceRecordChannel::new(WorkspaceType::MicrosoftTeams, ch_id, created_name);
                ch.team_id = Some(tid.to_owned());
                Some(ch)
            }
            WorkspaceType::Mattermost => {
                let (server_url, token, default_team_id) = auth.mattermost_credentials()?;
                let tid = team_id.map(str::to_owned).or(default_team_id)?;
                if self
                    .ssrf_policy
                    .validate_url_and_ips(&server_url, &[])
                    .is_err()
                {
                    return None;
                }
                let slug = sanitize_slack_channel_name(channel_name);
                let resp = self
                    .http
                    .post(format!("{server_url}/api/v4/channels"))
                    .bearer_auth(&token)
                    .json(&json!({
                        "team_id": tid,
                        "name": slug,
                        "display_name": channel_name,
                        "type": if is_private { "P" } else { "O" }
                    }))
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let body: Value = resp.json().await.ok()?;
                let id = body.get("id").and_then(Value::as_str)?.to_owned();
                let mut ch = WorkspaceRecordChannel::new(WorkspaceType::Mattermost, id, slug);
                ch.team_id = Some(tid);
                Some(ch)
            }
            WorkspaceType::Matrix => {
                let (homeserver, token) = auth.matrix_credentials()?;
                if self
                    .ssrf_policy
                    .validate_url_and_ips(&homeserver, &[])
                    .is_err()
                {
                    return None;
                }
                let resp = self
                    .http
                    .post(format!("{homeserver}/_matrix/client/v3/createRoom"))
                    .bearer_auth(&token)
                    .json(&json!({
                        "name": channel_name,
                        "preset": if is_private { "private_chat" } else { "public_chat" }
                    }))
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let body: Value = resp.json().await.ok()?;
                let room_id = body.get("room_id").and_then(Value::as_str)?.to_owned();
                Some(WorkspaceRecordChannel::new(
                    WorkspaceType::Matrix,
                    room_id,
                    channel_name,
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_to_channel(
        &self,
        auth: &DecryptedWorkspaceAuth,
        channel_id: &str,
        team_id: Option<&str>,
        is_chat: bool,
        title: &str,
        (markdown, mentions): (&str, &[WorkspaceMention]),
        slack_buttons: &[SlackButton],
        teams_buttons: &[TeamsCardButton],
        thread_ts: Option<&str>,
    ) -> Option<String> {
        match auth.workspace_type {
            WorkspaceType::Slack => {
                let mut inputs = Vec::new();
                if !title.trim().is_empty() {
                    inputs.push(SlackBlockInput::Header(title.to_owned()));
                }
                inputs.push(SlackBlockInput::Markdown(markdown.to_owned()));
                if !slack_buttons.is_empty() {
                    inputs.push(SlackBlockInput::Buttons(slack_buttons.to_vec()));
                }
                let built = build_slack_blocks(&inputs, &HashMap::new(), false);
                let fallback = if title.trim().is_empty() {
                    workspace_message_time::to_plain_text(&without_mentions(markdown, mentions))
                } else {
                    title.to_owned()
                };
                self.slack
                    .chat_post_message(&auth.auth_token, channel_id, &fallback, &built, thread_ts)
                    .await
                    .ok()
                    .map(|r| r.ts)
            }
            WorkspaceType::MicrosoftTeams => {
                let bot_token = self.resolve_teams_bot_token(auth).await?;
                let service_url = auth.teams_service_url();
                let target_conv = if is_chat || channel_id.starts_with("19:") {
                    channel_id.to_owned()
                } else if let Some(tid) = team_id {
                    format!("{channel_id};teamId={tid}")
                } else {
                    channel_id.to_owned()
                };
                self.teams
                    .send_proactive_card_mentioning(
                        service_url.as_deref(),
                        &target_conv,
                        &bot_token,
                        (title, markdown),
                        teams_buttons,
                        mentions,
                    )
                    .await
                    .ok()
                    .map(|r| r.activity_id)
            }
            WorkspaceType::Mattermost => {
                let (server_url, token, _) = auth.mattermost_credentials()?;
                if self
                    .ssrf_policy
                    .validate_url_and_ips(&server_url, &[])
                    .is_err()
                {
                    return None;
                }
                let mut body = json!({
                    "channel_id": channel_id,
                    "message": mattermost_text::message_text(markdown, mentions)
                });
                if let Some(root_id) = thread_ts {
                    body["root_id"] = json!(root_id);
                }
                let resp = self
                    .http
                    .post(format!("{server_url}/api/v4/posts"))
                    .bearer_auth(&token)
                    .json(&body)
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let parsed: Value = resp.json().await.ok()?;
                Some(
                    parsed
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                )
            }
            WorkspaceType::Matrix => {
                let (homeserver, token) = auth.matrix_credentials()?;
                if self
                    .ssrf_policy
                    .validate_url_and_ips(&homeserver, &[])
                    .is_err()
                {
                    return None;
                }
                let txn_id = Uuid::new_v4().to_string();
                let encoded_room =
                    url::form_urlencoded::byte_serialize(channel_id.as_bytes()).collect::<String>();
                let mut event = json!({
                    "msgtype": "m.text",
                    "body": workspace_message_time::to_plain_text(markdown)
                });
                if !mentions.is_empty() {
                    let user_ids: Vec<&str> = mentions
                        .iter()
                        .map(|mention| mention.workspace_user_id.as_str())
                        .collect();
                    event["m.mentions"] = json!({ "user_ids": user_ids });
                }
                let resp = self
                    .http
                    .put(format!(
                        "{homeserver}/_matrix/client/v3/rooms/{encoded_room}/send/m.room.message/{txn_id}"
                    ))
                    .bearer_auth(&token)
                    .json(&event)
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let parsed: Value = resp.json().await.ok()?;
                Some(
                    parsed
                        .get("event_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn update_posted_message(
        &self,
        auth: &DecryptedWorkspaceAuth,
        channel_id: &str,
        message_id: &str,
        title: &str,
        markdown: &str,
        slack_buttons: &[SlackButton],
        teams_buttons: &[TeamsCardButton],
    ) -> bool {
        match auth.workspace_type {
            WorkspaceType::Slack => {
                let mut inputs = Vec::new();
                if !title.trim().is_empty() {
                    inputs.push(SlackBlockInput::Header(title.to_owned()));
                }
                inputs.push(SlackBlockInput::Markdown(markdown.to_owned()));
                if !slack_buttons.is_empty() {
                    inputs.push(SlackBlockInput::Buttons(slack_buttons.to_vec()));
                }
                let built = build_slack_blocks(&inputs, &HashMap::new(), false);
                self.slack
                    .chat_update(
                        &auth.auth_token,
                        channel_id,
                        message_id,
                        title,
                        &built.blocks,
                    )
                    .await
                    .is_ok()
            }
            WorkspaceType::MicrosoftTeams => {
                let Some(bot_token) = self.resolve_teams_bot_token(auth).await else {
                    return false;
                };
                let service_url = auth.teams_service_url();
                self.teams
                    .update_proactive_card(
                        service_url.as_deref(),
                        channel_id,
                        message_id,
                        &bot_token,
                        title,
                        markdown,
                        teams_buttons,
                    )
                    .await
                    .is_ok()
            }
            WorkspaceType::Mattermost => {
                let Some((server_url, token, _)) = auth.mattermost_credentials() else {
                    return false;
                };
                if self
                    .ssrf_policy
                    .validate_url_and_ips(&server_url, &[])
                    .is_err()
                {
                    return false;
                }
                self.http
                    .put(format!("{server_url}/api/v4/posts/{message_id}/patch"))
                    .bearer_auth(&token)
                    .json(&json!({ "message": mattermost_text::message_text(markdown, &[]) }))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success())
            }
            WorkspaceType::Matrix => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn upsert_live_message(
        &self,
        project_id: &str,
        workspace_type: WorkspaceType,
        channel_id: &str,
        channel_name: Option<&str>,
        team_id: Option<&str>,
        destination_type: &str,
        message_key: &str,
        message_id: &str,
        content_hash: &str,
        message_data: Value,
    ) {
        let Ok(pid) = Uuid::try_parse(project_id) else {
            return;
        };
        let existing = sqlx::query(
            r#"
            SELECT "_id"
            FROM "WorkspaceLiveMessage"
            WHERE "projectId" = $1
              AND "workspaceType" = $2
              AND "channelId" = $3
              AND "messageKey" = $4
              AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(pid)
        .bind(workspace_type.as_str())
        .bind(channel_id)
        .bind(message_key)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        if let Some(row) = existing {
            let row_id: Uuid = row.get("_id");
            let _ = sqlx::query(
                r#"
                UPDATE "WorkspaceLiveMessage"
                SET "messageId" = $2,
                    "contentHash" = $3,
                    "messageData" = $4,
                    "updatedAt" = NOW()
                WHERE "_id" = $1
                "#,
            )
            .bind(row_id)
            .bind(message_id)
            .bind(content_hash)
            .bind(message_data)
            .execute(&self.pool)
            .await;
        } else {
            let id = Uuid::new_v4();
            let now = Utc::now();
            let _ = sqlx::query(
                r#"
                INSERT INTO "WorkspaceLiveMessage" (
                    "_id", "projectId", "workspaceType", "channelId", "channelName",
                    "teamId", "destinationType", "messageKey", "messageId",
                    "contentHash", "messageData", "createdAt", "updatedAt", "version"
                ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12, 1)
                "#,
            )
            .bind(id)
            .bind(pid)
            .bind(workspace_type.as_str())
            .bind(channel_id)
            .bind(channel_name)
            .bind(team_id)
            .bind(destination_type)
            .bind(message_key)
            .bind(message_id)
            .bind(content_hash)
            .bind(message_data)
            .bind(now)
            .execute(&self.pool)
            .await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn log_workspace_post(
        &self,
        record: &WorkspaceRecord,
        workspace_type: WorkspaceType,
        channel_id: &str,
        channel_name: Option<&str>,
        thread_id: Option<&str>,
        message: &str,
        status: &str,
        status_message: Option<&str>,
    ) {
        let Ok(pid) = Uuid::try_parse(&record.project_id) else {
            return;
        };
        let rec_uuid = Uuid::try_parse(&record.id).ok();
        let (inc_id, alert_id, inc_ep_id, alert_ep_id, maint_id, mon_id, oncall_id) = match record
            .event_type
        {
            WorkspaceEventType::Incident => (rec_uuid, None, None, None, None, None, None),
            WorkspaceEventType::Alert => (None, rec_uuid, None, None, None, None, None),
            WorkspaceEventType::IncidentEpisode => (None, None, rec_uuid, None, None, None, None),
            WorkspaceEventType::AlertEpisode => (None, None, None, rec_uuid, None, None, None),
            WorkspaceEventType::ScheduledMaintenance => {
                (None, None, None, None, rec_uuid, None, None)
            }
            WorkspaceEventType::Monitor => (None, None, None, None, None, rec_uuid, None),
            WorkspaceEventType::OnCallDutyPolicy => (None, None, None, None, None, None, rec_uuid),
            _ => (None, None, None, None, None, None, None),
        };
        let id = Uuid::new_v4();
        let now = Utc::now();
        let _ = sqlx::query(
            r#"
            INSERT INTO "WorkspaceNotificationLog" (
                "_id", "projectId", "workspaceType", "channelId", "channelName",
                "threadId", "message", "status", "statusMessage",
                "incidentId", "alertId", "incidentEpisodeId", "alertEpisodeId",
                "scheduledMaintenanceId", "monitorId", "onCallDutyPolicyId",
                "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12, $13,
                $14, $15, $16,
                $17, $17, 1
            )
            "#,
        )
        .bind(id)
        .bind(pid)
        .bind(workspace_type.as_str())
        .bind(channel_id)
        .bind(channel_name)
        .bind(thread_id)
        .bind(message)
        .bind(status)
        .bind(status_message)
        .bind(inc_id)
        .bind(alert_id)
        .bind(inc_ep_id)
        .bind(alert_ep_id)
        .bind(maint_id)
        .bind(mon_id)
        .bind(oncall_id)
        .bind(now)
        .execute(&self.pool)
        .await;
    }

    fn build_record_buttons(
        &self,
        record: &WorkspaceRecord,
    ) -> (Vec<SlackButton>, Vec<TeamsCardButton>) {
        let base = self.public_base_url.trim_end_matches('/');
        let (ack_action, resolve_action, note_action, view_path) = match record.event_type {
            WorkspaceEventType::Incident => (
                "AcknowledgeIncident",
                "ResolveIncident",
                "AddIncidentNote",
                format!(
                    "{base}/dashboard/{}/incidents/{}",
                    record.project_id, record.id
                ),
            ),
            WorkspaceEventType::Alert => (
                "AcknowledgeAlert",
                "ResolveAlert",
                "AddAlertNote",
                format!(
                    "{base}/dashboard/{}/alerts/{}",
                    record.project_id, record.id
                ),
            ),
            WorkspaceEventType::IncidentEpisode => (
                "AcknowledgeIncidentEpisode",
                "ResolveIncidentEpisode",
                "AddIncidentEpisodeNote",
                format!(
                    "{base}/dashboard/{}/incidents/episodes/{}",
                    record.project_id, record.id
                ),
            ),
            WorkspaceEventType::AlertEpisode => (
                "AcknowledgeAlertEpisode",
                "ResolveAlertEpisode",
                "AddAlertEpisodeNote",
                format!(
                    "{base}/dashboard/{}/alerts/episodes/{}",
                    record.project_id, record.id
                ),
            ),
            WorkspaceEventType::ScheduledMaintenance => (
                "MarkAsOngoing",
                "MarkAsComplete",
                "AddMaintenanceNote",
                format!(
                    "{base}/dashboard/{}/scheduled-maintenance-events/{}",
                    record.project_id, record.id
                ),
            ),
            _ => return (Vec::new(), Vec::new()),
        };

        let ack_label = if record.event_type == WorkspaceEventType::ScheduledMaintenance {
            "Mark as Ongoing"
        } else {
            "Acknowledge"
        };
        let resolve_label = if record.event_type == WorkspaceEventType::ScheduledMaintenance {
            "Mark as Complete"
        } else {
            "Resolve"
        };

        let slack = vec![
            SlackButton {
                title: ack_label.to_owned(),
                action_id: ack_action.to_owned(),
                value: Some(record.id.clone()),
                url: None,
                style: Some("primary".to_owned()),
            },
            SlackButton {
                title: resolve_label.to_owned(),
                action_id: resolve_action.to_owned(),
                value: Some(record.id.clone()),
                url: None,
                style: None,
            },
            SlackButton {
                title: "Add Note".to_owned(),
                action_id: note_action.to_owned(),
                value: Some(record.id.clone()),
                url: None,
                style: None,
            },
            SlackButton {
                title: "View in OneUptime".to_owned(),
                action_id: "ViewRecord".to_owned(),
                value: None,
                url: Some(view_path.clone()),
                style: None,
            },
        ];

        let teams = vec![
            TeamsCardButton {
                title: ack_label.to_owned(),
                url: None,
                data: Some(json!({ "actionId": ack_action, "actionValue": record.id })),
            },
            TeamsCardButton {
                title: resolve_label.to_owned(),
                url: None,
                data: Some(json!({ "actionId": resolve_action, "actionValue": record.id })),
            },
            TeamsCardButton {
                title: "View in OneUptime".to_owned(),
                url: Some(view_path),
                data: None,
            },
        ];

        (slack, teams)
    }

    async fn run_on_call_policy_live_refresh(&self, execution_log_id: &str) {
        let Ok(exec_id) = Uuid::try_parse(execution_log_id) else {
            return;
        };
        let Ok(Some(exec_row)) = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusMessage",
                   "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
            FROM "OnCallDutyPolicyExecutionLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(exec_id)
        .fetch_optional(&self.pool)
        .await
        else {
            return;
        };
        let project_id = exec_row.get::<Uuid, _>("projectId").to_string();
        let status: String = exec_row
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Executing".to_owned());
        let status_message: String = exec_row
            .try_get::<Option<String>, _>("statusMessage")
            .ok()
            .flatten()
            .unwrap_or_default();

        let paged_rows = sqlx::query(
            r#"
            SELECT u."name", u."email", l."status"
            FROM "UserOnCallLog" l
            LEFT JOIN "User" u ON u."_id" = l."userId"
            WHERE l."onCallDutyPolicyExecutionLogId" = $1 AND l."deletedAt" IS NULL
            ORDER BY l."createdAt" ASC
            LIMIT 25
            "#,
        )
        .bind(exec_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut lines = vec![format!("**On-Call Policy Run** — Status: **{status}**")];
        if !status_message.trim().is_empty() {
            lines.push(status_message);
        }
        for pr in &paged_rows {
            let who = pr
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| pr.try_get::<Option<String>, _>("email").ok().flatten())
                .unwrap_or_else(|| "On-call responder".to_owned());
            let st = pr
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Notified".to_owned());
            lines.push(format!("- {who}: {st}"));
        }
        let markdown = lines.join("\n");
        let content_hash = hash_str(&markdown);
        let message_key = format!("on-call-run:{execution_log_id}");

        let auths = self.load_project_workspace_auths(&project_id).await;
        if auths.is_empty() {
            return;
        }
        let existing_live = sqlx::query(
            r#"
            SELECT "workspaceType", "channelId", "messageId", "contentHash"
            FROM "WorkspaceLiveMessage"
            WHERE "projectId" = $1
              AND "messageKey" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(Uuid::try_parse(&project_id).unwrap_or_default())
        .bind(&message_key)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        if !existing_live.is_empty() {
            for row in existing_live {
                let ws_str: String = row.get("workspaceType");
                let Some(ws_type) = WorkspaceType::from_value(&ws_str) else {
                    continue;
                };
                let prev_hash = row
                    .try_get::<Option<String>, _>("contentHash")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if prev_hash == content_hash {
                    continue;
                }
                let channel_id: String = row.get("channelId");
                let message_id: String = row.get("messageId");
                if let Some(auth) = auths.iter().find(|a| a.workspace_type == ws_type) {
                    if self
                        .update_posted_message(
                            auth,
                            &channel_id,
                            &message_id,
                            "On-Call Policy Run",
                            &markdown,
                            &[],
                            &[],
                        )
                        .await
                    {
                        self.upsert_live_message(
                            &project_id,
                            ws_type,
                            &channel_id,
                            None,
                            None,
                            "Channel",
                            &message_key,
                            &message_id,
                            &content_hash,
                            json!({ "executionLogId": execution_log_id }),
                        )
                        .await;
                    }
                }
            }
            return;
        }

        // First post for this execution log: route to the triggered record's channels if any.
        let target_record = exec_row
            .try_get::<Option<Uuid>, _>("triggeredByIncidentId")
            .ok()
            .flatten()
            .map(|id| {
                WorkspaceRecord::new(&project_id, WorkspaceEventType::Incident, id.to_string())
            })
            .or_else(|| {
                exec_row
                    .try_get::<Option<Uuid>, _>("triggeredByAlertId")
                    .ok()
                    .flatten()
                    .map(|id| {
                        WorkspaceRecord::new(&project_id, WorkspaceEventType::Alert, id.to_string())
                    })
            })
            .or_else(|| {
                exec_row
                    .try_get::<Option<Uuid>, _>("triggeredByIncidentEpisodeId")
                    .ok()
                    .flatten()
                    .map(|id| {
                        WorkspaceRecord::new(
                            &project_id,
                            WorkspaceEventType::IncidentEpisode,
                            id.to_string(),
                        )
                    })
            })
            .or_else(|| {
                exec_row
                    .try_get::<Option<Uuid>, _>("triggeredByAlertEpisodeId")
                    .ok()
                    .flatten()
                    .map(|id| {
                        WorkspaceRecord::new(
                            &project_id,
                            WorkspaceEventType::AlertEpisode,
                            id.to_string(),
                        )
                    })
            });

        if let Some(rec) = target_record {
            let mut msg = WorkspaceMessage::new(rec, markdown);
            msg.keep_posts_as = Some(message_key);
            msg.update_kinds = Some(vec![WorkspaceUpdateKind::Paging]);
            let _ = self.post_message(&msg).await;
        }
    }
}

#[derive(Debug, Clone)]
struct LoadedWorkspaceRule {
    id: String,
    workspace_type: WorkspaceType,
    rule: Value,
}

#[derive(Debug, Clone)]
struct RecordSnapshot {
    #[allow(dead_code)]
    table: &'static str,
    title: String,
    description: String,
    number: Option<i64>,
    number_with_prefix: Option<String>,
    state_id: Option<String>,
    state_name: Option<String>,
    severity_id: Option<String>,
    severity_name: Option<String>,
    is_private: bool,
    existing_channels: Vec<WorkspaceRecordChannel>,
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    let val = row.get(key)?;
    if let Some(s) = val.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    if let Some(s) = val.get("value").and_then(Value::as_str) {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    None
}

fn hash_str(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    hex::encode(hasher.finalize())
}

fn parse_record_channels(val: Option<&Value>) -> Vec<WorkspaceRecordChannel> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(ws_str) = item.get("workspaceType").and_then(Value::as_str) else {
            continue;
        };
        let Some(ws_type) = WorkspaceType::from_value(ws_str) else {
            continue;
        };
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut ch = WorkspaceRecordChannel::new(ws_type, id, name);
        ch.team_id = item
            .get("teamId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        ch.notification_rule_ids = item
            .get("notificationRuleIds")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        // A channel stored before a channel kept several rules names its one rule
        // (`NotificationRuleWorkspaceChannelUtil.isChannelOfRule` reads both).
        if let Some(rule_id) = item
            .get("notificationRuleId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            if !ch
                .notification_rule_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(rule_id))
            {
                ch.notification_rule_ids.insert(0, rule_id.to_owned());
            }
        }
        out.push(ch);
    }
    out
}

fn rule_bool(rule: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .find_map(|k| rule.get(*k).and_then(Value::as_bool))
        .unwrap_or(false)
}

/// Whether `rule`, for records of `event_type`, adds the people `reason` names to the channels it
/// opens (`NotificationRuleInvites.isInviting`): its switch for them is on. A rule that does not
/// say whether it adds the people given a role adds them when it adds the owners or the people
/// paged. Only incidents and their episodes give roles, and only they, alerts and alert episodes
/// page.
fn rule_invites(
    rule: &Value,
    event_type: WorkspaceEventType,
    reason: WorkspaceInviteReason,
) -> bool {
    use WorkspaceEventType as Kind;
    let gives_roles = matches!(event_type, Kind::Incident | Kind::IncidentEpisode);
    let pages = gives_roles || matches!(event_type, Kind::Alert | Kind::AlertEpisode);
    let owners =
        event_type.has_record_channels() && rule_bool(rule, &["shouldInviteOwnersToNewChannel"]);
    let on_call = pages && rule_bool(rule, &["shouldAutomaticallyInviteOnCallUsersToNewChannel"]);
    match reason {
        WorkspaceInviteReason::Owners => owners,
        WorkspaceInviteReason::OnCall => on_call,
        WorkspaceInviteReason::Roles => {
            gives_roles
                && rule
                    .get("shouldInviteIncidentRolesToNewChannel")
                    .and_then(Value::as_bool)
                    .unwrap_or(owners || on_call)
        }
    }
}

/// The channels of a record people are invited to for `reason`: those one of the rules that asked
/// for the channel adds them to (`getRulesOfRecordChannelsInviting`, `isChannelOfRule`).
fn channels_inviting<'a>(
    rules: &[LoadedWorkspaceRule],
    channels: &'a [WorkspaceRecordChannel],
    event_type: WorkspaceEventType,
    reason: WorkspaceInviteReason,
) -> Vec<&'a WorkspaceRecordChannel> {
    channels
        .iter()
        .filter(|channel| {
            rules.iter().any(|rule| {
                rule.workspace_type == channel.workspace_type
                    && channel
                        .notification_rule_ids
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&rule.id))
                    && rule_invites(&rule.rule, event_type, reason)
            })
        })
        .collect()
}

fn rule_str<'a>(rule: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| rule.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn rule_string_list(rule: &Value, keys: &[&str]) -> Vec<String> {
    for k in keys {
        if let Some(arr) = rule.get(*k).and_then(Value::as_array) {
            return arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("value").and_then(Value::as_str))
                        .or_else(|| v.get("id").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .collect();
        }
    }
    Vec::new()
}

/// Whether a message of `kinds` goes wherever the record's messages go, whatever the rules
/// chose (Node's `NotificationRuleUpdates.isPostedEverywhere`): one that says nothing of its
/// kind, and one of a kind every rule posts (`ALWAYS_POSTED_UPDATE_KINDS`: `Created`,
/// `VideoCallStarted`).
fn is_posted_everywhere(kinds: Option<&[WorkspaceUpdateKind]>) -> bool {
    kinds.is_none_or(|kinds| {
        kinds.is_empty()
            || kinds.iter().any(|kind| {
                matches!(
                    kind,
                    WorkspaceUpdateKind::Created | WorkspaceUpdateKind::VideoCallStarted
                )
            })
    })
}

/// Whether `rule` posts a message of `wanted` (Node's `NotificationRuleUpdates.wantsUpdate`):
/// one posted everywhere ([`is_posted_everywhere`]), or one of the updates the rule chose on
/// its Updates step (`updatesToPost`). A rule with no list - saved before rules chose, or set
/// to every update - posts every update.
fn rule_wants_update_kind(rule: &Value, wanted: Option<&[WorkspaceUpdateKind]>) -> bool {
    let Some(kinds) = wanted.filter(|_| !is_posted_everywhere(wanted)) else {
        return true;
    };
    let Some(chosen) = rule.get("updatesToPost").and_then(Value::as_array) else {
        return true;
    };
    kinds
        .iter()
        .any(|kind| chosen.iter().any(|c| c.as_str() == Some(kind.as_str())))
}

/// Whether `rule` mentions the person who comes on call in its hand-off lines (Node's
/// `NotificationRuleUpdates.isMentioningWhoIsOnCall`): only when it says so, and only while
/// it posts who is on call now.
fn rule_mentions_who_is_on_call(rule: &Value) -> bool {
    rule.get("shouldMentionWhoIsOnCall")
        .and_then(Value::as_bool)
        == Some(true)
        && rule_wants_update_kind(rule, Some(&[WorkspaceUpdateKind::OnCallNow]))
}

/// A rule test a destination's rule must also pass (Node's `onlyWhereRule`).
type RuleTest = fn(&Value) -> bool;

/// Whether a message of `kinds` is posted in `channel`, a channel OneUptime opened for the
/// record (Node's `NotificationRuleUpdates.isWantedInChannel`): when one of the rules it was
/// opened for wants it (and passes `only_where_rule`). A channel stored before its rules were
/// recorded, or whose every rule was deleted since, has no rule left to ask, and gets every
/// message - but none that only a rule's own test lets through.
fn record_channel_wants(
    channel: &WorkspaceRecordChannel,
    rules: &[LoadedWorkspaceRule],
    kinds: Option<&[WorkspaceUpdateKind]>,
    only_where_rule: Option<RuleTest>,
) -> bool {
    if only_where_rule.is_none() && is_posted_everywhere(kinds) {
        return true;
    }
    let mut rules_of_channel = rules
        .iter()
        .filter(|loaded| {
            loaded.workspace_type == channel.workspace_type
                && channel
                    .notification_rule_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&loaded.id))
        })
        .peekable();
    if rules_of_channel.peek().is_none() {
        return only_where_rule.is_none();
    }
    rules_of_channel.any(|loaded| {
        rule_wants_update_kind(&loaded.rule, kinds)
            && only_where_rule.is_none_or(|test| test(&loaded.rule))
    })
}

/// A place a message goes (Node's `WorkspaceMessagePayload`): its workspace, the channel or
/// chat it is posted in, the channel's name, a Microsoft Teams channel's team, and whether it
/// is a Microsoft Teams chat.
type Destination = (WorkspaceType, String, Option<String>, Option<String>, bool);

/// Every place a message of `kinds` about a record goes (Node's
/// `WorkspaceNotificationRuleService.getMessageDestinations`): the channels OneUptime opened
/// for the record that a rule they were opened for wants it in ([`record_channel_wants`]),
/// and - unless `only_record_channels` - the existing channels and chats named by the record's
/// matching rules that want it ([`rule_wants_update_kind`]). A channel two rules name gets
/// the message when either wants it, once. With `only_where_rule`, only where a rule that
/// wants it also passes that test.
fn message_destinations(
    rules: &[LoadedWorkspaceRule],
    snap: Option<&RecordSnapshot>,
    kinds: Option<&[WorkspaceUpdateKind]>,
    only_record_channels: bool,
    only_where_rule: Option<RuleTest>,
) -> Vec<Destination> {
    let mut destinations: Vec<Destination> = Vec::new();
    let mut seen: HashSet<(WorkspaceType, String)> = HashSet::new();

    if let Some(s) = snap {
        for ch in &s.existing_channels {
            if !record_channel_wants(ch, rules, kinds, only_where_rule) {
                continue;
            }
            if seen.insert((ch.workspace_type, ch.id.clone())) {
                destinations.push((
                    ch.workspace_type,
                    ch.id.clone(),
                    Some(ch.name.clone()),
                    ch.team_id.clone(),
                    false,
                ));
            }
        }
    }

    if only_record_channels {
        return destinations;
    }
    for loaded in rules {
        if !rule_matches_snapshot(&loaded.rule, snap)
            || !rule_wants_update_kind(&loaded.rule, kinds)
            || !only_where_rule.is_none_or(|test| test(&loaded.rule))
        {
            continue;
        }
        if !rule_bool(
            &loaded.rule,
            &[
                "shouldPostToExistingChannel",
                "postToExistingChannel",
                "shouldPostToExistingChannels",
            ],
        ) && rule_string_list(
            &loaded.rule,
            &[
                "existingChannelNames",
                "existingChannelIds",
                "existingChatIds",
            ],
        )
        .is_empty()
        {
            continue;
        }
        let team_id =
            rule_str(&loaded.rule, &["teamId", "microsoftTeamsTeamId"]).map(str::to_owned);
        for ch_id in rule_string_list(
            &loaded.rule,
            &["existingChannelIds", "existingChannelNames"],
        ) {
            if seen.insert((loaded.workspace_type, ch_id.clone())) {
                destinations.push((loaded.workspace_type, ch_id, None, team_id.clone(), false));
            }
        }
        for chat_id in rule_string_list(&loaded.rule, &["existingChatIds"]) {
            if seen.insert((loaded.workspace_type, chat_id.clone())) {
                destinations.push((loaded.workspace_type, chat_id, None, None, true));
            }
        }
    }
    destinations
}

/// The places a message goes, as one of several messages about one change, each said for the
/// channels that want it said that way (Node's `getMessageDestinationsWanting`): where a rule
/// wants one of its `update_kinds`; when given, only where a rule also wants one of its
/// `also_wanted_update_kinds`, and nowhere a rule wants one of its `not_wanted_update_kinds`;
/// and for a hand-off line said with the person on call mentioned and without (`mentioning`),
/// only where a rule that wants it mentions them (`true`), or only where none does (`false`).
///
/// So an on-call hand-off is one message in every channel: "now on call, then Bob" where a
/// rule wants who is on call now and who is next, "now on call" where one wants only the
/// first, "next on call" where one wants only the second, never two of them in one channel.
fn message_destinations_wanting(
    rules: &[LoadedWorkspaceRule],
    snap: Option<&RecordSnapshot>,
    message: &WorkspaceMessage,
) -> Vec<Destination> {
    let mut destinations = message_destinations(
        rules,
        snap,
        message.update_kinds.as_deref(),
        message.only_record_channels,
        None,
    );
    if destinations.is_empty() {
        return destinations;
    }
    // The places a message of `kinds` goes, by where each goes (`getKeysWanting`).
    let keys_wanting = |kinds: Option<&[WorkspaceUpdateKind]>,
                        only_where_rule: Option<RuleTest>| {
        message_destinations(rules, snap, kinds, false, only_where_rule)
            .into_iter()
            .map(|(ws_type, id, ..)| (ws_type, id))
            .collect::<HashSet<_>>()
    };
    let also_wanted = message
        .also_wanted_update_kinds
        .as_deref()
        .filter(|kinds| !kinds.is_empty())
        .map(|kinds| keys_wanting(Some(kinds), None));
    let not_wanted = message
        .not_wanted_update_kinds
        .as_deref()
        .filter(|kinds| !kinds.is_empty())
        .map(|kinds| keys_wanting(Some(kinds), None));
    let mention_wanted = message.mentioning.map(|_| {
        keys_wanting(
            message.update_kinds.as_deref(),
            Some(rule_mentions_who_is_on_call),
        )
    });
    destinations.retain(|(ws_type, channel_id, ..)| {
        let key = (*ws_type, channel_id.clone());
        also_wanted
            .as_ref()
            .is_none_or(|channels| channels.contains(&key))
            && not_wanted
                .as_ref()
                .is_none_or(|channels| !channels.contains(&key))
            && mention_wanted
                .as_ref()
                .is_none_or(|channels| Some(channels.contains(&key)) == message.mentioning)
    });
    destinations
}

/// `NotificationRuleConditionCheckOn.SloErrorBudgetPolicyChange`.
const SLO_POLICY_CHANGE_CHECK_ON: &str = "Error Budget Policy Change";
/// `NotificationRuleConditionCheckOn.SloStatusChange`.
const SLO_STATUS_CHANGE_CHECK_ON: &str = "SLO Status Change";

/// What an SLO a message is about holds for its rules' conditions (`getRecordValues` of an
/// SLO, and its owners): its name, itself, its labels and its owners as they are now, and
/// what moved, as the evaluation that committed it says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SloConditionValues {
    name: String,
    slo_ids: Vec<String>,
    label_ids: Vec<String>,
    owner_ids: Vec<String>,
    policy_changes: Vec<String>,
    status_change: Vec<String>,
}

impl SloConditionValues {
    /// What the SLO holds for the condition on `check_on`; `None` for a field an SLO does
    /// not have, on which no condition matches.
    fn get(&self, check_on: &str) -> Option<ConditionValue> {
        let list = |values: &[String]| Some(ConditionValue::List(values.to_vec()));
        match check_on {
            "SLO Name" => Some(ConditionValue::Text(self.name.clone())),
            "SLOs" => list(&self.slo_ids),
            "SLO Labels" => list(&self.label_ids),
            "SLO Owner" => list(&self.owner_ids),
            SLO_POLICY_CHANGE_CHECK_ON => list(&self.policy_changes),
            SLO_STATUS_CHANGE_CHECK_ON => list(&self.status_change),
            _ => None,
        }
    }
}

/// A condition with nothing in it (`isEmptyCondition`): no value, an empty list, or blank
/// text.
fn is_empty_condition(filter: &Value) -> bool {
    match filter.get("value") {
        None | Some(Value::Null) => true,
        Some(Value::Array(values)) => values.is_empty(),
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Bool(flag)) => !flag,
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(Value::Object(_)) => false,
    }
}

/// A condition type as Node writes it (`ConditionType`).
fn parse_condition_type(value: &str) -> Option<ConditionType> {
    Some(match value {
        "Equal To" => ConditionType::EqualTo,
        "Not Equal To" => ConditionType::NotEqualTo,
        "Greater Than" => ConditionType::GreaterThan,
        "Less Than" => ConditionType::LessThan,
        "Greater Than Or Equal To" => ConditionType::GreaterThanOrEqualTo,
        "Less Than Or Equal To" => ConditionType::LessThanOrEqualTo,
        "Contains" => ConditionType::Contains,
        "Contains Any" => ConditionType::ContainsAny,
        "Not Contains" => ConditionType::NotContains,
        "Starts With" => ConditionType::StartsWith,
        "Ends With" => ConditionType::EndsWith,
        "Is Empty" => ConditionType::IsEmpty,
        "Is Not Empty" => ConditionType::IsNotEmpty,
        "True" => ConditionType::True,
        "False" => ConditionType::False,
        "Contains All" => ConditionType::ContainsAll,
        _ => return None,
    })
}

/// A condition's value as it was saved: one text, or a list of texts.
fn filter_value(filter: &Value) -> Option<ConditionValue> {
    match filter.get("value")? {
        Value::String(text) => Some(ConditionValue::Text(text.clone())),
        Value::Array(values) => Some(ConditionValue::List(
            values
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        )),
        _ => None,
    }
}

/// Whether a rule posts the SLO change a message is (`SloRuleChanges.getRuleForKind`, then
/// `WorkspaceNotificationRuleUtil.isRuleMatching`): a rule with no change condition posts
/// the error budget policy's changes, one with an SLO Status Change condition posts status
/// changes (and the policy's only with an Error Budget Policy Change condition too), and the
/// other kind's condition is left out of the match.
fn slo_rule_matches(rule: &Value, values: &SloConditionValues, is_status_change: bool) -> bool {
    let filters: Vec<&Value> = rule
        .get("filters")
        .and_then(Value::as_array)
        .map(|filters| filters.iter().collect())
        .unwrap_or_default();
    let picks = |check_on: &str| {
        filters.iter().any(|filter| {
            filter.get("checkOn").and_then(Value::as_str) == Some(check_on)
                && !is_empty_condition(filter)
        })
    };
    let picks_status = picks(SLO_STATUS_CHANGE_CHECK_ON);
    let picks_policy = picks(SLO_POLICY_CHANGE_CHECK_ON);
    let posts = if is_status_change {
        picks_status
    } else {
        !picks_status || picks_policy
    };
    if !posts {
        return false;
    }
    let other_kind = if is_status_change {
        SLO_POLICY_CHANGE_CHECK_ON
    } else {
        SLO_STATUS_CHANGE_CHECK_ON
    };
    let filters: Vec<&Value> = filters
        .into_iter()
        .filter(|filter| filter.get("checkOn").and_then(Value::as_str) != Some(other_kind))
        .collect();
    if filters.is_empty() {
        return true;
    }
    let match_all = match rule.get("filterCondition").and_then(Value::as_str) {
        Some("All") => true,
        Some("Any") => false,
        _ => return false,
    };
    for filter in filters {
        let Some(condition) = filter
            .get("conditionType")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        else {
            continue;
        };
        let check_on = filter.get("checkOn").and_then(Value::as_str).unwrap_or("");
        let matched = parse_condition_type(condition).is_some_and(|condition| {
            does_condition_value_match(
                values.get(check_on).as_ref(),
                condition,
                filter_value(filter).as_ref(),
            )
        });
        if match_all && !matched {
            return false;
        }
        if !match_all && matched {
            return true;
        }
    }
    match_all
}

fn rule_matches_snapshot(rule: &Value, snap: Option<&RecordSnapshot>) -> bool {
    let Some(filters) = rule.get("filters").and_then(Value::as_array) else {
        return true;
    };
    if filters.is_empty() {
        return true;
    }
    let Some(snap) = snap else {
        return true;
    };
    let match_any = rule
        .get("filterCondition")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("Any"));

    let check_filter = |f: &Value| -> bool {
        let check_on = f
            .get("checkOn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let cond = f
            .get("conditionType")
            .and_then(Value::as_str)
            .unwrap_or("EqualTo")
            .to_ascii_lowercase();
        let filter_val = f
            .get("value")
            .map(|v| {
                if let Some(s) = v.as_str() {
                    vec![s.to_owned()]
                } else if let Some(arr) = v.as_array() {
                    arr.iter()
                        .filter_map(|x| {
                            x.as_str()
                                .or_else(|| x.get("value").and_then(Value::as_str))
                                .map(str::to_owned)
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default();

        let record_val: Option<String> = if check_on.contains("title") || check_on.contains("name")
        {
            Some(snap.title.clone())
        } else if check_on.contains("description") {
            Some(snap.description.clone())
        } else if check_on.contains("severity") {
            snap.severity_id.clone()
        } else if check_on.contains("state") {
            snap.state_id.clone()
        } else if check_on.contains("private") {
            Some(if snap.is_private { "true" } else { "false" }.to_owned())
        } else {
            return true;
        };

        let rv = record_val.unwrap_or_default();
        if cond.contains("notcontains") {
            !filter_val.iter().any(|v| rv.contains(v.as_str()))
        } else if cond.contains("contains") {
            filter_val.iter().any(|v| rv.contains(v.as_str()))
        } else if cond.contains("notequal") {
            !filter_val.iter().any(|v| v == &rv)
        } else if cond.contains("isempty") {
            rv.is_empty()
        } else if cond.contains("isnotempty") {
            !rv.is_empty()
        } else {
            filter_val.is_empty() || filter_val.iter().any(|v| v == &rv)
        }
    };

    if match_any {
        filters.iter().any(check_filter)
    } else {
        filters.iter().all(check_filter)
    }
}

fn format_channel_name(
    template: Option<&str>,
    event_type: WorkspaceEventType,
    name: &WorkspaceChannelNameSource,
) -> String {
    let prefix = template
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(match event_type {
            WorkspaceEventType::Incident => "oneuptime-incident",
            WorkspaceEventType::Alert => "oneuptime-alert",
            WorkspaceEventType::IncidentEpisode => "oneuptime-incident-episode",
            WorkspaceEventType::AlertEpisode => "oneuptime-alert-episode",
            WorkspaceEventType::ScheduledMaintenance => "oneuptime-maintenance",
            WorkspaceEventType::Monitor => "oneuptime-monitor",
            WorkspaceEventType::OnCallDutyPolicy => "oneuptime-on-call",
            _ => "oneuptime",
        });
    let suffix = match name {
        WorkspaceChannelNameSource::Numbered {
            number,
            number_with_prefix,
        } => number_with_prefix
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| number.to_string()),
        WorkspaceChannelNameSource::Named { name } => name.clone(),
    };
    sanitize_slack_channel_name(&format!("{prefix}-{suffix}"))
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
        let snap = self.load_record_snapshot(record).await;
        let rules = self.load_rules(&record.project_id, record.event_type).await;
        let auths = self.load_project_workspace_auths(&record.project_id).await;
        if rules.is_empty() || auths.is_empty() {
            return WorkspaceChannelsCreated::default();
        }

        let mut channels = snap
            .as_ref()
            .map(|s| s.existing_channels.clone())
            .unwrap_or_default();
        let mut newly_created = Vec::new();
        let mut members_not_added = Vec::new();

        for loaded in &rules {
            if !rule_matches_snapshot(&loaded.rule, snap.as_ref()) {
                continue;
            }
            if !rule_bool(
                &loaded.rule,
                &["shouldCreateNewChannel", "createNewChannel"],
            ) {
                continue;
            }
            let Some(auth) = auths
                .iter()
                .find(|a| a.workspace_type == loaded.workspace_type)
            else {
                continue;
            };
            let template = rule_str(
                &loaded.rule,
                &["newChannelTemplateName", "newChannelPrefix"],
            );
            let channel_name = format_channel_name(template, record.event_type, name);
            let team_id = rule_str(&loaded.rule, &["teamId", "microsoftTeamsTeamId"]);

            // Reuse existing channel of same workspace + name if already opened.
            if let Some(existing) = channels
                .iter_mut()
                .find(|c| c.workspace_type == loaded.workspace_type && c.name == channel_name)
            {
                if !existing.notification_rule_ids.contains(&loaded.id) {
                    existing.notification_rule_ids.push(loaded.id.clone());
                }
                continue;
            }

            let rule_private = is_private
                || rule_bool(
                    &loaded.rule,
                    &["isNewChannelPrivate", "createPrivateChannel"],
                );
            if let Some(mut created) = self
                .create_channel_in_workspace(auth, &channel_name, rule_private, team_id)
                .await
            {
                created.notification_rule_ids.push(loaded.id.clone());
                let invite_users =
                    rule_string_list(&loaded.rule, &["inviteUsersToNewChannel", "inviteUserIds"]);
                if !invite_users.is_empty() {
                    let (ws_users, missing) = self
                        .resolve_workspace_user_ids(
                            &record.project_id,
                            loaded.workspace_type,
                            &invite_users,
                        )
                        .await;
                    let mut failed_ou_users = missing;
                    if loaded.workspace_type == WorkspaceType::Slack && !ws_users.is_empty() {
                        if let Ok(failed_ws) = self
                            .slack
                            .conversations_invite(&auth.auth_token, &created.id, &ws_users)
                            .await
                        {
                            for f in failed_ws {
                                if !failed_ou_users.contains(&f) {
                                    failed_ou_users.push(f);
                                }
                            }
                        }
                    }
                    if !failed_ou_users.is_empty() {
                        members_not_added.push(ChannelMembersNotAdded::new(
                            loaded.workspace_type,
                            vec![created.clone()],
                            failed_ou_users,
                        ));
                    }
                }
                newly_created.push(created.clone());
                channels.push(created);
            }
        }

        if !newly_created.is_empty() {
            self.save_record_channels(record, &channels).await;
        }
        WorkspaceChannelsCreated::new(newly_created, members_not_added)
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        let Some(snap) = self.load_record_snapshot(record).await else {
            return Vec::new();
        };
        let name_source = if let Some(num) = snap.number {
            WorkspaceChannelNameSource::Numbered {
                number: num,
                number_with_prefix: snap.number_with_prefix.clone(),
            }
        } else {
            WorkspaceChannelNameSource::Named {
                name: snap.title.clone(),
            }
        };
        self.open_record_channels(record, &name_source, snap.is_private)
            .await
            .channels
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        if members.is_empty() {
            return;
        }
        let auths = self.load_project_workspace_auths(&record.project_id).await;
        for group in members {
            if group.user_ids.is_empty() {
                continue;
            }
            let Some(auth) = auths
                .iter()
                .find(|a| a.workspace_type == group.workspace_type)
            else {
                continue;
            };
            let notice = format!(
                "Could not invite {} team member(s) to this channel because their {} account is not connected to OneUptime.",
                group.user_ids.len(),
                group.workspace_type.as_str()
            );
            for ch in &group.channels {
                let _ = self
                    .post_to_channel(
                        auth,
                        &ch.id,
                        ch.team_id.as_deref(),
                        false,
                        "",
                        (&notice, &[]),
                        &[],
                        &[],
                        None,
                    )
                    .await;
            }
        }
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        let auths = self
            .load_project_workspace_auths(&message.record.project_id)
            .await;
        if auths.is_empty() {
            return Vec::new();
        }
        let snap = self.load_record_snapshot(&message.record).await;
        let rules = self
            .load_rules(&message.record.project_id, message.record.event_type)
            .await;
        // An SLO's message is one kind of change - of its error budget policy, or of its
        // status - and its rules are matched against the SLO as it is now and that change,
        // each with the conditions that pick its kind (`SloRuleChanges`). An SLO has no
        // channels of its own, and nothing is posted of one that is not there.
        let (rules, snap) =
            if message.record.event_type == WorkspaceEventType::ServiceLevelObjective {
                let Some(values) = self
                    .load_slo_condition_values(&message.record, &rules)
                    .await
                else {
                    return Vec::new();
                };
                let is_status_change = message.record.slo_changes.status_change.is_some();
                let matching: Vec<LoadedWorkspaceRule> = rules
                    .into_iter()
                    .filter(|loaded| slo_rule_matches(&loaded.rule, &values, is_status_change))
                    .collect();
                (matching, None)
            } else {
                (rules, snap)
            };

        let wants_created_card = message
            .blocks
            .contains(&WorkspaceMessageBlocks::CreatedCard);
        let (slack_buttons, teams_buttons) = if wants_created_card {
            self.build_record_buttons(&message.record)
        } else {
            (Vec::new(), Vec::new())
        };
        let header_title = snap
            .as_ref()
            .map(|s| {
                if let Some(num) = s.number_with_prefix.as_deref() {
                    format!("{num}: {}", s.title)
                } else {
                    s.title.clone()
                }
            })
            .unwrap_or_default();

        // Where it goes: the record's channels and its rules' channels and chats that want it
        // (`getMessageDestinationsWanting`).
        let destinations = message_destinations_wanting(&rules, snap.as_ref(), message);

        let mut posted = Vec::new();
        for (ws_type, channel_id, channel_name, team_id, is_chat) in destinations {
            if let Some(skip) = &message.except_channel {
                if skip.workspace_type == ws_type && skip.channel_id == channel_id {
                    continue;
                }
            }
            let Some(auth) = auths.iter().find(|a| a.workspace_type == ws_type) else {
                continue;
            };
            let body_md = message
                .markdown_by_workspace_type
                .iter()
                .find(|(wt, _)| *wt == ws_type)
                .map(|(_, s)| s.as_str())
                .unwrap_or(message.markdown.as_str());
            let mentions = message
                .mentions_by_workspace_type
                .iter()
                .find(|(wt, _)| *wt == ws_type)
                .map_or(&[][..], |(_, mentions)| mentions.as_slice());

            let title_for_post = if wants_created_card {
                header_title.as_str()
            } else {
                ""
            };
            // As a log shows it: whom it mentions by name, its moments in UTC.
            let logged =
                workspace_message_time::to_plain_text(&without_mentions(body_md, mentions));
            if let Some(msg_id) = self
                .post_to_channel(
                    auth,
                    &channel_id,
                    team_id.as_deref(),
                    is_chat,
                    title_for_post,
                    (body_md, mentions),
                    &slack_buttons,
                    &teams_buttons,
                    None,
                )
                .await
            {
                let live_key = message.keep_posts_as.clone().or_else(|| {
                    wants_created_card.then(|| {
                        format!(
                            "record:{}:{}:created-card",
                            message.record.event_type.as_str(),
                            message.record.id
                        )
                    })
                });
                if let Some(key) = live_key {
                    self.upsert_live_message(
                        &message.record.project_id,
                        ws_type,
                        &channel_id,
                        channel_name.as_deref(),
                        team_id.as_deref(),
                        if is_chat { "Chat" } else { "Channel" },
                        &key,
                        &msg_id,
                        &hash_str(body_md),
                        json!({
                            "eventType": message.record.event_type.as_str(),
                            "recordId": message.record.id
                        }),
                    )
                    .await;
                }
                self.log_workspace_post(
                    &message.record,
                    ws_type,
                    &channel_id,
                    channel_name.as_deref(),
                    Some(&msg_id),
                    &logged,
                    "Success",
                    None,
                )
                .await;
                let mut pm = WorkspacePostedMessage::new(ws_type, channel_id, msg_id);
                pm.channel_name = channel_name;
                pm.team_id = team_id;
                pm.is_chat = is_chat;
                posted.push(pm);
            } else {
                self.log_workspace_post(
                    &message.record,
                    ws_type,
                    &channel_id,
                    channel_name.as_deref(),
                    None,
                    &logged,
                    "Error",
                    Some("Failed to deliver workspace message"),
                )
                .await;
            }
        }
        posted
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
            &self.pool,
            &self.slack,
            &auth_token,
            project_id,
            user_id,
            workspace_type,
        )
        .await
    }

    async fn post_messages_together(&self, messages: &[WorkspaceMessageOfMany]) {
        let mut grouped: BTreeMap<(String, String, Option<String>), Vec<&WorkspaceMessage>> =
            BTreeMap::new();
        for item in messages {
            let key = (
                item.message.record.project_id.clone(),
                item.say_together_as.clone(),
                item.message.author_user_id.clone(),
            );
            grouped.entry(key).or_default().push(&item.message);
        }
        for (_, group) in grouped {
            if group.len() == 1 {
                if let Some(first) = group.first() {
                    let _ = self.post_message(first).await;
                }
                continue;
            }
            if let Some(first) = group.first() {
                let combined_md = group
                    .iter()
                    .map(|m| m.markdown.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n---\n\n");
                let mut combined = (*first).clone();
                combined.markdown = combined_md;
                let _ = self.post_message(&combined).await;
            }
        }
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        if user_ids.is_empty() {
            return;
        }
        let Some(snap) = self.load_record_snapshot(record).await else {
            return;
        };
        if snap.existing_channels.is_empty() {
            return;
        }
        let rules = self.load_rules(&record.project_id, record.event_type).await;
        let channels =
            channels_inviting(&rules, &snap.existing_channels, record.event_type, reason);
        if channels.is_empty() {
            return;
        }
        let user_ids = self.members_among(&record.project_id, user_ids).await;
        if user_ids.is_empty() {
            return;
        }
        let auths = self.load_project_workspace_auths(&record.project_id).await;
        for ch in channels {
            let Some(auth) = auths.iter().find(|a| a.workspace_type == ch.workspace_type) else {
                continue;
            };
            let (ws_users, _) = self
                .resolve_workspace_user_ids(&record.project_id, ch.workspace_type, &user_ids)
                .await;
            if ws_users.is_empty() {
                continue;
            }
            match ch.workspace_type {
                WorkspaceType::Slack => {
                    let _ = self
                        .slack
                        .conversations_invite(&auth.auth_token, &ch.id, &ws_users)
                        .await;
                }
                WorkspaceType::Mattermost => {
                    if let Some((server_url, token, _)) = auth.mattermost_credentials() {
                        if self
                            .ssrf_policy
                            .validate_url_and_ips(&server_url, &[])
                            .is_ok()
                        {
                            for uid in &ws_users {
                                let _ = self
                                    .http
                                    .post(format!("{server_url}/api/v4/channels/{}/members", ch.id))
                                    .bearer_auth(&token)
                                    .json(&json!({ "user_id": uid }))
                                    .send()
                                    .await;
                            }
                        }
                    }
                }
                WorkspaceType::Matrix => {
                    if let Some((homeserver, token)) = auth.matrix_credentials() {
                        if self
                            .ssrf_policy
                            .validate_url_and_ips(&homeserver, &[])
                            .is_ok()
                        {
                            let encoded = url::form_urlencoded::byte_serialize(ch.id.as_bytes())
                                .collect::<String>();
                            for uid in &ws_users {
                                let _ = self
                                    .http
                                    .post(format!(
                                        "{homeserver}/_matrix/client/v3/rooms/{encoded}/invite"
                                    ))
                                    .bearer_auth(&token)
                                    .json(&json!({ "user_id": uid }))
                                    .send()
                                    .await;
                            }
                        }
                    }
                }
                WorkspaceType::MicrosoftTeams => {}
            }
        }
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        if team_ids.is_empty() {
            return;
        }
        let uuids: Vec<Uuid> = team_ids
            .iter()
            .filter_map(|s| Uuid::try_parse(s).ok())
            .collect();
        if uuids.is_empty() {
            return;
        }
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT "userId"
            FROM "TeamMember"
            WHERE "teamId" = ANY($1)
              AND "hasAcceptedInvitation" = true
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let user_ids: Vec<String> = rows
            .into_iter()
            .filter_map(|r| r.try_get::<Uuid, _>("userId").ok().map(|u| u.to_string()))
            .collect();
        self.invite_users(record, &user_ids, WorkspaceInviteReason::Owners)
            .await;
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        let Some(snap) = self.load_record_snapshot(record).await else {
            return;
        };
        if snap.existing_channels.is_empty() {
            return;
        }
        let auths = self.load_project_workspace_auths(&record.project_id).await;
        for ch in &snap.existing_channels {
            let Some(auth) = auths.iter().find(|a| a.workspace_type == ch.workspace_type) else {
                continue;
            };
            if !markdown.trim().is_empty() {
                let _ = self
                    .post_to_channel(
                        auth,
                        &ch.id,
                        ch.team_id.as_deref(),
                        false,
                        "",
                        (markdown, &[]),
                        &[],
                        &[],
                        None,
                    )
                    .await;
            }
            match ch.workspace_type {
                WorkspaceType::Slack => {
                    let _ = self
                        .slack
                        .conversations_archive(&auth.auth_token, &ch.id)
                        .await;
                }
                WorkspaceType::MicrosoftTeams => {
                    if let Some(tid) = ch.team_id.as_deref() {
                        let _ = self
                            .teams
                            .archive_team_channel(&auth.auth_token, tid, &ch.id)
                            .await;
                    }
                }
                WorkspaceType::Mattermost => {
                    if let Some((server_url, token, _)) = auth.mattermost_credentials() {
                        if self
                            .ssrf_policy
                            .validate_url_and_ips(&server_url, &[])
                            .is_ok()
                        {
                            let _ = self
                                .http
                                .delete(format!("{server_url}/api/v4/channels/{}", ch.id))
                                .bearer_auth(&token)
                                .send()
                                .await;
                        }
                    }
                }
                WorkspaceType::Matrix => {}
            }
        }
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        let Some(snap) = self.load_record_snapshot(record).await else {
            return;
        };
        if snap.existing_channels.is_empty() {
            return;
        }
        let mut parts = Vec::new();
        if let Some(num) = snap.number_with_prefix.as_deref() {
            parts.push(num.to_owned());
        }
        if !snap.title.trim().is_empty() {
            parts.push(snap.title.clone());
        }
        if let Some(st) = snap.state_name.as_deref() {
            parts.push(format!("State: {st}"));
        }
        if let Some(sev) = snap.severity_name.as_deref() {
            parts.push(format!("Severity: {sev}"));
        }
        let topic = parts.join(" | ");
        let auths = self.load_project_workspace_auths(&record.project_id).await;
        for ch in &snap.existing_channels {
            let Some(auth) = auths.iter().find(|a| a.workspace_type == ch.workspace_type) else {
                continue;
            };
            match ch.workspace_type {
                WorkspaceType::Slack => {
                    let _ = self
                        .slack
                        .conversations_set_topic(&auth.auth_token, &ch.id, &topic)
                        .await;
                }
                WorkspaceType::Mattermost => {
                    if let Some((server_url, token, _)) = auth.mattermost_credentials() {
                        if self
                            .ssrf_policy
                            .validate_url_and_ips(&server_url, &[])
                            .is_ok()
                        {
                            let _ = self
                                .http
                                .put(format!("{server_url}/api/v4/channels/{}/patch", ch.id))
                                .bearer_auth(&token)
                                .json(&json!({ "header": topic }))
                                .send()
                                .await;
                        }
                    }
                }
                WorkspaceType::Matrix => {
                    if let Some((homeserver, token)) = auth.matrix_credentials() {
                        if self
                            .ssrf_policy
                            .validate_url_and_ips(&homeserver, &[])
                            .is_ok()
                        {
                            let encoded = url::form_urlencoded::byte_serialize(ch.id.as_bytes())
                                .collect::<String>();
                            let _ = self
                                .http
                                .put(format!(
                                    "{homeserver}/_matrix/client/v3/rooms/{encoded}/state/m.room.topic/"
                                ))
                                .bearer_auth(&token)
                                .json(&json!({ "topic": topic }))
                                .send()
                                .await;
                        }
                    }
                }
                WorkspaceType::MicrosoftTeams => {}
            }
        }
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        let Some(snap) = self.load_record_snapshot(record).await else {
            return;
        };
        let Ok(pid) = Uuid::try_parse(&record.project_id) else {
            return;
        };
        let message_key = format!(
            "record:{}:{}:created-card",
            record.event_type.as_str(),
            record.id
        );
        let rows = sqlx::query(
            r#"
            SELECT "workspaceType", "channelId", "messageId"
            FROM "WorkspaceLiveMessage"
            WHERE "projectId" = $1
              AND "messageKey" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(pid)
        .bind(&message_key)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        if rows.is_empty() {
            return;
        }
        let auths = self.load_project_workspace_auths(&record.project_id).await;
        let (slack_buttons, teams_buttons) = self.build_record_buttons(record);
        let title = if let Some(num) = snap.number_with_prefix.as_deref() {
            format!("{num}: {}", snap.title)
        } else {
            snap.title.clone()
        };
        let mut lines = Vec::new();
        if let Some(st) = snap.state_name.as_deref() {
            lines.push(format!("**State:** {st}"));
        }
        if let Some(sev) = snap.severity_name.as_deref() {
            lines.push(format!("**Severity:** {sev}"));
        }
        if !snap.description.trim().is_empty() {
            lines.push(snap.description.clone());
        }
        let markdown = lines.join("\n");
        let content_hash = hash_str(&markdown);

        for row in rows {
            let ws_str: String = row.get("workspaceType");
            let Some(ws_type) = WorkspaceType::from_value(&ws_str) else {
                continue;
            };
            let channel_id: String = row.get("channelId");
            let message_id: String = row.get("messageId");
            if let Some(auth) = auths.iter().find(|a| a.workspace_type == ws_type) {
                if self
                    .update_posted_message(
                        auth,
                        &channel_id,
                        &message_id,
                        &title,
                        &markdown,
                        &slack_buttons,
                        &teams_buttons,
                    )
                    .await
                {
                    self.upsert_live_message(
                        &record.project_id,
                        ws_type,
                        &channel_id,
                        None,
                        None,
                        "Channel",
                        &message_key,
                        &message_id,
                        &content_hash,
                        json!({
                            "eventType": record.event_type.as_str(),
                            "recordId": record.id
                        }),
                    )
                    .await;
                }
            }
        }
    }

    fn refresh_on_call_policy_run_message(&self, execution_log_id: &str) {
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
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                loop {
                    engine.run_on_call_policy_live_refresh(&key).await;
                    let run_again = {
                        let mut state = engine.on_call_refresh_state.lock();
                        if state.get(&key).copied().unwrap_or(false) {
                            state.insert(key.clone(), false);
                            true
                        } else {
                            state.remove(&key);
                            false
                        }
                    };
                    if !run_again {
                        break;
                    }
                }
            });
        } else {
            self.on_call_refresh_state.lock().remove(&key);
        }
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
        let (slack_buttons, teams_buttons) = message.buttons();
        let auths = self
            .load_project_workspace_auths(&approval.project_id)
            .await;
        let rules = self
            .load_rules(&approval.project_id, WorkspaceEventType::SecurityCase)
            .await;
        let message_key = format!("playbook-approval:{run_id}:{}", approval.step_index);
        let mut kept = 0usize;
        let mut seen = HashSet::new();

        for loaded in &rules {
            if !rule_wants_update_kind(
                &loaded.rule,
                Some(&[WorkspaceUpdateKind::ApprovalRequested]),
            ) {
                continue;
            }
            let Some(auth) = auths
                .iter()
                .find(|a| a.workspace_type == loaded.workspace_type)
            else {
                continue;
            };
            let team_id = rule_str(&loaded.rule, &["teamId", "microsoftTeamsTeamId"]);
            for ch_id in rule_string_list(
                &loaded.rule,
                &["existingChannelIds", "existingChannelNames"],
            ) {
                if !seen.insert((loaded.workspace_type, ch_id.clone())) {
                    continue;
                }
                if let Some(msg_id) = self
                    .post_to_channel(
                        auth,
                        &ch_id,
                        team_id,
                        false,
                        "",
                        (&message.markdown, &[]),
                        &slack_buttons,
                        &teams_buttons,
                        None,
                    )
                    .await
                {
                    self.upsert_live_message(
                        &approval.project_id,
                        loaded.workspace_type,
                        &ch_id,
                        None,
                        team_id,
                        "Channel",
                        &message_key,
                        &msg_id,
                        &hash_str(&message.markdown),
                        json!({
                            "runId": approval.run_id,
                            "stepIndex": approval.step_index
                        }),
                    )
                    .await;
                    kept += 1;
                }
            }
        }
        kept
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        let (Ok(pid), Ok(run_uuid)) = (Uuid::try_parse(project_id), Uuid::try_parse(run_id))
        else {
            return;
        };
        let prefix = format!("playbook-approval:{run_id}:%");
        let rows = sqlx::query(
            r#"
            SELECT "workspaceType", "channelId", "messageId", "messageKey", "teamId"
            FROM "WorkspaceLiveMessage"
            WHERE "projectId" = $1
              AND "messageKey" LIKE $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(pid)
        .bind(&prefix)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        if rows.is_empty() {
            return;
        }

        let auths = self.load_project_workspace_auths(project_id).await;
        let mut messages: HashMap<u32, Option<PlaybookApprovalMessage>> = HashMap::new();
        for row in rows {
            let ws_str: String = row.get("workspaceType");
            let Some(ws_type) = WorkspaceType::from_value(&ws_str) else {
                continue;
            };
            let channel_id: String = row.get("channelId");
            let message_id: String = row.get("messageId");
            let message_key: String = row.get("messageKey");
            let team_id: Option<String> = row.try_get("teamId").ok().flatten();
            // The step a copy asks about is the last part of its key.
            let Some(step_index) = message_key
                .rsplit(':')
                .next()
                .and_then(|index| index.parse::<u32>().ok())
            else {
                continue;
            };
            if !messages.contains_key(&step_index) {
                let message = self
                    .playbook_approval_message(pid, run_uuid, step_index)
                    .await;
                messages.insert(step_index, message);
            }
            // A step that still waits says what it said: nothing is drawn again.
            let Some(Some(message)) = messages.get(&step_index) else {
                continue;
            };
            if message.is_waiting {
                continue;
            }
            let (slack_buttons, teams_buttons) = message.buttons();
            let Some(auth) = auths.iter().find(|a| a.workspace_type == ws_type) else {
                continue;
            };
            if self
                .update_posted_message(
                    auth,
                    &channel_id,
                    &message_id,
                    "",
                    &message.markdown,
                    &slack_buttons,
                    &teams_buttons,
                )
                .await
            {
                self.upsert_live_message(
                    project_id,
                    ws_type,
                    &channel_id,
                    None,
                    team_id.as_deref(),
                    "Channel",
                    &message_key,
                    &message_id,
                    &hash_str(&message.markdown),
                    json!({ "runId": run_id, "stepIndex": step_index }),
                )
                .await;
            }
        }
    }
}

/// A playbook step's approval message, as [`LiveWorkspaceMessaging::playbook_approval_message`]
/// draws it.
struct PlaybookApprovalMessage {
    markdown: String,
    /// Whether the step still waits: only then are there decision buttons.
    is_waiting: bool,
    /// Approve, Approve Some… and Reject, signed: `(title, action id, value)`.
    decisions: Vec<(&'static str, &'static str, String)>,
    /// The approval on the case in OneUptime.
    case_url: String,
}

impl PlaybookApprovalMessage {
    /// The message's buttons: the decisions, then Open Case.
    fn buttons(&self) -> (Vec<SlackButton>, Vec<TeamsCardButton>) {
        let mut slack = Vec::new();
        let mut teams = Vec::new();
        for (title, action_id, value) in &self.decisions {
            slack.push(SlackButton {
                title: (*title).to_owned(),
                action_id: (*action_id).to_owned(),
                value: Some(value.clone()),
                url: None,
                style: (*action_id == APPROVE).then(|| "primary".to_owned()),
            });
            teams.push(TeamsCardButton {
                title: (*title).to_owned(),
                url: None,
                data: Some(json!({ "actionId": action_id, "actionValue": value })),
            });
        }
        slack.push(SlackButton {
            title: BUTTON_OPEN_CASE.to_owned(),
            action_id: OPEN_CASE.to_owned(),
            value: None,
            url: Some(self.case_url.clone()),
            style: None,
        });
        teams.push(TeamsCardButton {
            title: BUTTON_OPEN_CASE.to_owned(),
            url: Some(self.case_url.clone()),
            data: None,
        });
        (slack, teams)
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

// ============================================================================
// Workspace Job Helpers (#14450 Findings 5, 6, 8)
// ============================================================================

/// Node's `WorkspaceUserGroup.syncState` shape (`#14450` Finding 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceUserGroupSyncState {
    pub members: Vec<String>,
    pub left_out: Vec<String>,
    pub is_turned_off: bool,
    pub problem: Option<String>,
    pub synced_at: String,
}

/// Syncs one `WorkspaceUserGroup` row with its Slack user group (`#14450` Finding 5):
/// resolves real on-call OneUptime user IDs, maps them to Slack user IDs via
/// `WorkspaceUserAuthToken`, calls `usergroups.users.update` (or disables the group
/// when no on-call Slack users exist), and writes Node's exact `syncState` shape.
pub async fn sync_workspace_user_group(
    pool: &PgPool,
    service: &Arc<PgService>,
    slack: &SlackClient,
    group_id: &str,
    on_call_user_ids: &[String],
) -> Result<WorkspaceUserGroupSyncState, String> {
    let gid = Uuid::try_parse(group_id).map_err(|e| e.to_string())?;
    let row = sqlx::query(
        r#"
        SELECT "_id", "projectId", "workspaceType", "workspaceGroupId", "syncState"
        FROM "WorkspaceUserGroup"
        WHERE "_id" = $1 AND "deletedAt" IS NULL
        "#,
    )
    .bind(gid)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "WorkspaceUserGroup not found".to_owned())?;

    let project_id = row.get::<Uuid, _>("projectId").to_string();
    let workspace_type: String = row.get("workspaceType");
    let workspace_group_id = row
        .try_get::<Option<String>, _>("workspaceGroupId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let prev_turned_off = row
        .try_get::<Option<Value>, _>("syncState")
        .ok()
        .flatten()
        .and_then(|v| v.get("isTurnedOff").and_then(Value::as_bool))
        .unwrap_or(false);

    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(service), "")
        .with_slack_client(slack.clone());
    let auths = engine.load_project_workspace_auths(&project_id).await;
    let slack_auth = auths
        .iter()
        .find(|a| a.workspace_type == WorkspaceType::Slack);

    let (resolved_ws_users, left_out) = engine
        .resolve_workspace_user_ids(&project_id, WorkspaceType::Slack, on_call_user_ids)
        .await;

    let now = Utc::now();
    let mut is_turned_off = false;
    let mut problem: Option<String> = None;

    if workspace_type != "Slack" {
        problem = Some(format!(
            "User group sync is only supported for Slack workspaces (got {workspace_type})."
        ));
    } else if workspace_group_id.trim().is_empty() {
        problem = Some("Workspace group ID is missing.".to_owned());
    } else if let Some(auth) = slack_auth {
        if resolved_ws_users.is_empty() {
            match slack
                .usergroups_disable(&auth.auth_token, &workspace_group_id)
                .await
            {
                Ok(_) => is_turned_off = true,
                Err(e) => problem = Some(e.to_string()),
            }
        } else {
            if prev_turned_off {
                let _ = slack
                    .usergroups_enable(&auth.auth_token, &workspace_group_id)
                    .await;
            }
            if let Err(e) = slack
                .usergroups_users_update(&auth.auth_token, &workspace_group_id, &resolved_ws_users)
                .await
            {
                problem = Some(e.to_string());
            }
        }
    } else {
        problem = Some("Slack workspace is not connected for this project.".to_owned());
    }

    let state = WorkspaceUserGroupSyncState {
        members: resolved_ws_users,
        left_out,
        is_turned_off,
        problem,
        synced_at: now.to_rfc3339(),
    };
    let next_sync_at = now + ChronoDuration::minutes(5);
    sqlx::query(
        r#"
        UPDATE "WorkspaceUserGroup"
        SET "syncState" = $2,
            "syncedAt" = $3,
            "nextSyncAt" = $4,
            "updatedAt" = $3
        WHERE "_id" = $1
        "#,
    )
    .bind(gid)
    .bind(serde_json::to_value(&state).unwrap_or(Value::Null))
    .bind(now)
    .bind(next_sync_at)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    Ok(state)
}

/// Computes the next scheduled send time for a `WorkspaceNotificationSummary` from
/// its `recurringInterval` JSON (e.g. `{"intervalType": "Day", "intervalCount": 1}`).
pub fn compute_next_summary_send_at(
    now: DateTime<Utc>,
    recurring_interval: Option<&Value>,
) -> DateTime<Utc> {
    let inner = recurring_interval
        .and_then(|v| v.get("value").or(Some(v)))
        .and_then(Value::as_object);
    let interval_type = inner
        .and_then(|m| m.get("intervalType").and_then(Value::as_str))
        .unwrap_or("Day")
        .to_ascii_lowercase();
    let count = inner
        .and_then(|m| m.get("intervalCount").and_then(Value::as_i64))
        .unwrap_or(1)
        .max(1);
    match interval_type.as_str() {
        "minute" | "minutes" => now + ChronoDuration::minutes(count),
        "hour" | "hours" => now + ChronoDuration::hours(count),
        "week" | "weeks" => now + ChronoDuration::weeks(count),
        "month" | "months" => now + ChronoDuration::days(30 * count),
        _ => now + ChronoDuration::days(count),
    }
}

/// Sends one `WorkspaceNotificationSummary` to its configured channels FIRST and only
/// advances `lastSentAt` + `nextSendAt` after at least one channel delivery succeeds (`#14450` Finding 6).
pub async fn send_workspace_notification_summary(
    pool: &PgPool,
    service: &Arc<PgService>,
    slack: &SlackClient,
    teams: &MicrosoftTeamsClient,
    summary_id: &str,
) -> Result<usize, String> {
    let sid = Uuid::try_parse(summary_id).map_err(|e| e.to_string())?;
    let row = sqlx::query(
        r#"
        SELECT "_id", "projectId", "name", "workspaceType", "summaryType",
               "channelNames", "teamName", "numberOfDaysOfData", "recurringInterval"
        FROM "WorkspaceNotificationSummary"
        WHERE "_id" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
        "#,
    )
    .bind(sid)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "WorkspaceNotificationSummary not found or disabled".to_owned())?;

    let project_id: Uuid = row.get("projectId");
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Summary".to_owned());
    let ws_str: String = row.get("workspaceType");
    let ws_type = WorkspaceType::from_value(&ws_str)
        .ok_or_else(|| format!("Unsupported workspaceType: {ws_str}"))?;
    let days = row
        .try_get::<Option<i32>, _>("numberOfDaysOfData")
        .ok()
        .flatten()
        .unwrap_or(7)
        .max(1);
    let channel_names: Vec<String> = row
        .try_get::<Option<Value>, _>("channelNames")
        .ok()
        .flatten()
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let recurring_interval: Option<Value> = row
        .try_get::<Option<Value>, _>("recurringInterval")
        .ok()
        .flatten();

    let since = Utc::now() - ChronoDuration::days(i64::from(days));
    let incident_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(since)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let alert_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(since)
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let markdown = format!(
        "**{name}** (last {days} day(s))\n- Incidents: **{incident_count}**\n- Alerts: **{alert_count}**"
    );

    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(service), "")
        .with_slack_client(slack.clone())
        .with_teams_client(teams.clone());
    let auths = engine
        .load_project_workspace_auths(&project_id.to_string())
        .await;
    let auth = auths
        .iter()
        .find(|a| a.workspace_type == ws_type)
        .ok_or_else(|| format!("Workspace {ws_str} is not connected for project"))?;

    let mut delivered = 0usize;
    for ch in &channel_names {
        if engine
            .post_to_channel(
                auth,
                ch,
                None,
                false,
                &name,
                (&markdown, &[]),
                &[],
                &[],
                None,
            )
            .await
            .is_some()
        {
            delivered += 1;
        }
    }

    if delivered == 0 {
        return Err("Summary delivery failed for all configured channels".to_owned());
    }

    // Only advance lastSentAt and nextSendAt AFTER delivery succeeded!
    let now = Utc::now();
    let next_send_at = compute_next_summary_send_at(now, recurring_interval.as_ref());
    sqlx::query(
        r#"
        UPDATE "WorkspaceNotificationSummary"
        SET "lastSentAt" = $2,
            "nextSendAt" = $3,
            "updatedAt" = $2
        WHERE "_id" = $1
        "#,
    )
    .bind(sid)
    .bind(now)
    .bind(next_send_at)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    Ok(delivered)
}

/// Records Microsoft Teams / Slack app health in `GlobalConfig` using Node's exact
/// `WorkspaceAppHealthStatus` JSON shape (`#14450` Finding 8).
pub fn build_workspace_app_health_status(ok: bool, error: Option<&str>) -> Value {
    json!({
        "status": if ok { "ok" } else { "error" },
        "checkedAt": Utc::now().to_rfc3339(),
        "error": error
    })
}

/// Polls Microsoft Teams channel messages for reaction-saved notes (📌 / pushpin / megaphone)
/// on active incidents with Teams channels (`#14450` Finding 8): a message is saved once, as a
/// private note on the incident, by the first person who reacted whose Microsoft Teams account
/// is connected in the incident's project and who may add the note - created as that member
/// through `PgService` ([`crate::chat_members`]). A reaction of anybody else saves nothing.
pub async fn sync_microsoft_teams_reaction_notes(
    pool: &PgPool,
    service: &Arc<PgService>,
    teams: &MicrosoftTeamsClient,
) -> usize {
    let rows = sqlx::query(
        r#"
        SELECT "_id", "projectId", "postUpdatesToWorkspaceChannels"
        FROM "Incident"
        WHERE "postUpdatesToWorkspaceChannels" IS NOT NULL
          AND "deletedAt" IS NULL
        ORDER BY "updatedAt" DESC
        LIMIT 50
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(service), "")
        .with_teams_client(teams.clone());
    let http = trusting_process_roots(Client::builder())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default();
    let mut created_notes = 0usize;

    for row in rows {
        let incident_id: Uuid = row.get("_id");
        let project_id: Uuid = row.get("projectId");
        let channels = parse_record_channels(
            row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                .ok()
                .flatten()
                .as_ref(),
        );
        let teams_channels: Vec<&WorkspaceRecordChannel> = channels
            .iter()
            .filter(|c| c.workspace_type == WorkspaceType::MicrosoftTeams)
            .collect();
        if teams_channels.is_empty() {
            continue;
        }
        let auths = engine
            .load_project_workspace_auths(&project_id.to_string())
            .await;
        let Some(auth) = auths
            .iter()
            .find(|a| a.workspace_type == WorkspaceType::MicrosoftTeams)
        else {
            continue;
        };

        for ch in teams_channels {
            let Some(team_id) = ch.team_id.as_deref() else {
                continue;
            };
            let url = format!(
                "{}/v1.0/teams/{team_id}/channels/{}/messages?$top=20",
                teams.cloud.hosts().graph_origin.trim_end_matches('/'),
                ch.id
            );
            let Ok(resp) = http.get(&url).bearer_auth(&auth.auth_token).send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(body) = resp.json::<Value>().await else {
                continue;
            };
            let Some(messages) = body.get("value").and_then(Value::as_array) else {
                continue;
            };
            for msg in messages {
                let Some(msg_id) = msg.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let reactors = note_reactors(msg);
                if reactors.is_empty() {
                    continue;
                }
                let content = msg
                    .pointer("/body/content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(note_text) = content else {
                    continue;
                };
                let marker = json!({
                    "workspaceType": "MicrosoftTeams",
                    "channelId": ch.id,
                    "messageId": msg_id
                });
                let exists: i64 = sqlx::query_scalar(
                    r#"
                    SELECT COUNT(*)
                    FROM "IncidentInternalNote"
                    WHERE "incidentId" = $1
                      AND "savedFromChatMessage"->>'messageId' = $2
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(incident_id)
                .bind(msg_id)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
                if exists > 0 {
                    continue;
                }
                if save_teams_reaction_note(
                    pool,
                    service,
                    ChatWorkspace::MicrosoftTeams(&auth.workspace_project_id),
                    project_id,
                    incident_id,
                    &reactors,
                    note_text,
                    &marker,
                )
                .await
                {
                    created_notes += 1;
                }
            }
        }
    }
    created_notes
}

/// Who reacted to a Microsoft Teams message with a note's reaction (📌, 📣), as Microsoft Graph
/// names them: their Microsoft Teams (Azure AD) account ids, in the order they reacted.
pub fn note_reactors(message: &Value) -> Vec<String> {
    let mut reactors: Vec<String> = Vec::new();
    for reaction in message
        .get("reactions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = reaction
            .get("reactionType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !matches!(kind, "📌" | "pushpin" | "megaphone" | "📣") {
            continue;
        }
        let Some(id) = reaction
            .pointer("/user/user/id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !reactors.iter().any(|kept| kept == id) {
            reactors.push(id.to_owned());
        }
    }
    reactors
}

/// Saves `note_text` as a private note on the incident `incident_id`, as the first of
/// `reactors` whose Microsoft Teams account is connected in `project_id` and who may add it:
/// created through `PgService` as that member, so their permissions, the plan, private
/// incidents and the note's hooks hold. `marker` - which message it came from - is written by
/// OneUptime itself. Whether a note was saved.
#[allow(clippy::too_many_arguments)]
pub async fn save_teams_reaction_note(
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    project_id: Uuid,
    incident_id: Uuid,
    reactors: &[String],
    note_text: &str,
    marker: &Value,
) -> bool {
    const ACTION: &str = "add a private note to this incident";
    for reactor in reactors {
        let saved = async {
            let member = member_in_project(pool, None, workspace, project_id, reactor).await?;
            read_as_member(
                service,
                pool,
                &member,
                ChatRecordKind::Incident,
                incident_id,
                &[],
                ACTION,
            )
            .await?;
            let mut data = Map::new();
            data.insert("incidentId".to_owned(), json!(incident_id.to_string()));
            data.insert("note".to_owned(), json!(note_text));
            let mut server_set = Map::new();
            server_set.insert("savedFromChatMessage".to_owned(), marker.clone());
            create_as_member(
                service,
                &member,
                "IncidentInternalNote",
                data,
                server_set,
                ACTION,
            )
            .await
        }
        .await;
        match saved {
            Ok(_) => return true,
            Err(refusal) => tracing::debug!(
                refusal = %refusal.text(workspace),
                "A Microsoft Teams reaction was not saved as a note for this person."
            ),
        }
    }
    false
}

#[cfg(test)]
mod slo_rule_tests {
    use super::*;

    fn values() -> SloConditionValues {
        SloConditionValues {
            name: "Checkout availability".to_owned(),
            slo_ids: vec!["slo-1".to_owned()],
            label_ids: vec!["label-1".to_owned()],
            owner_ids: vec!["user-1".to_owned()],
            policy_changes: vec!["Entered a more severe tier".to_owned()],
            status_change: Vec::new(),
        }
    }

    fn status_values(change: &str) -> SloConditionValues {
        SloConditionValues {
            policy_changes: Vec::new(),
            status_change: vec![change.to_owned()],
            ..values()
        }
    }

    #[test]
    fn a_rule_without_a_change_condition_posts_policy_changes_only() {
        let rule = json!({ "filterCondition": "All", "filters": [] });
        assert!(slo_rule_matches(&rule, &values(), false));
        assert!(!slo_rule_matches(
            &rule,
            &status_values("Budget exhausted"),
            true
        ));
    }

    #[test]
    fn a_status_change_condition_picks_status_changes() {
        let rule = json!({
            "filterCondition": "All",
            "filters": [
                { "checkOn": "SLO Status Change", "conditionType": "Contains Any", "value": ["Budget exhausted"] },
                { "checkOn": "SLO Name", "conditionType": "Contains", "value": "Checkout" }
            ]
        });
        assert!(slo_rule_matches(
            &rule,
            &status_values("Budget exhausted"),
            true
        ));
        assert!(!slo_rule_matches(
            &rule,
            &status_values("Became At Risk"),
            true
        ));
        // It posts no policy change without an Error Budget Policy Change condition.
        assert!(!slo_rule_matches(&rule, &values(), false));
    }

    #[test]
    fn a_rule_picking_both_matches_each_kind_without_the_other_kinds_condition() {
        let rule = json!({
            "filterCondition": "All",
            "filters": [
                { "checkOn": "SLO Status Change", "conditionType": "Contains Any", "value": ["Healthy again"] },
                { "checkOn": "Error Budget Policy Change", "conditionType": "Contains Any", "value": ["Entered a more severe tier"] }
            ]
        });
        assert!(slo_rule_matches(&rule, &values(), false));
        assert!(slo_rule_matches(
            &rule,
            &status_values("Healthy again"),
            true
        ));
    }

    #[test]
    fn labels_names_ids_and_owners_are_matched() {
        let rule = |check_on: &str, condition: &str, value: Value| {
            json!({
                "filterCondition": "Any",
                "filters": [{ "checkOn": check_on, "conditionType": condition, "value": value }]
            })
        };
        assert!(slo_rule_matches(
            &rule("SLO Labels", "Contains Any", json!(["label-1"])),
            &values(),
            false
        ));
        assert!(!slo_rule_matches(
            &rule("SLO Labels", "Contains Any", json!(["label-2"])),
            &values(),
            false
        ));
        assert!(slo_rule_matches(
            &rule("SLOs", "Contains Any", json!(["slo-1"])),
            &values(),
            false
        ));
        assert!(slo_rule_matches(
            &rule("SLO Owner", "Contains Any", json!(["user-1"])),
            &values(),
            false
        ));
        assert!(slo_rule_matches(
            &rule("SLO Name", "Starts With", json!("Checkout")),
            &values(),
            false
        ));
        // A field an SLO does not have matches nothing.
        assert!(!slo_rule_matches(
            &rule("Incident Title", "Contains", json!("x")),
            &values(),
            false
        ));
        // A rule saved without a filter condition matches nothing it filters.
        let no_condition = json!({ "filters": [{ "checkOn": "SLOs", "conditionType": "Contains Any", "value": ["slo-1"] }] });
        assert!(!slo_rule_matches(&no_condition, &values(), false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_invites_the_people_its_switches_name() {
        use WorkspaceEventType as Kind;
        use WorkspaceInviteReason as Why;
        let on = |switches: &[&str]| {
            Value::Object(
                switches
                    .iter()
                    .map(|switch| ((*switch).to_string(), json!(true)))
                    .collect(),
            )
        };
        let owners = on(&["shouldInviteOwnersToNewChannel"]);
        let on_call = on(&["shouldAutomaticallyInviteOnCallUsersToNewChannel"]);
        let roles = on(&["shouldInviteIncidentRolesToNewChannel"]);
        let no_roles = json!({
            "shouldInviteOwnersToNewChannel": true,
            "shouldInviteIncidentRolesToNewChannel": false,
        });
        for (rule, kind, why, invites) in [
            (&owners, Kind::Monitor, Why::Owners, true),
            (&owners, Kind::OnCallDutyPolicy, Why::Owners, true),
            (&owners, Kind::SecurityCase, Why::Owners, false),
            (&on_call, Kind::Monitor, Why::Owners, false),
            (&on_call, Kind::Alert, Why::OnCall, true),
            (&on_call, Kind::ScheduledMaintenance, Why::OnCall, false),
            (&roles, Kind::IncidentEpisode, Why::Roles, true),
            (&roles, Kind::AlertEpisode, Why::Roles, false),
            (&roles, Kind::Incident, Why::Owners, false),
            // A rule that does not say adds the roles with the owners or the people paged.
            (&owners, Kind::Incident, Why::Roles, true),
            (&on_call, Kind::IncidentEpisode, Why::Roles, true),
            (&no_roles, Kind::Incident, Why::Roles, false),
            (&Value::Null, Kind::Incident, Why::Roles, false),
        ] {
            assert_eq!(
                rule_invites(rule, kind, why),
                invites,
                "{rule} {kind:?} {why:?}"
            );
        }
    }

    #[test]
    fn people_join_the_channels_of_the_rules_that_invite_them() {
        let channel = |id: &str, workspace: WorkspaceType, rules: &[&str]| {
            let mut channel = WorkspaceRecordChannel::new(workspace, id, id);
            channel.notification_rule_ids = rules.iter().map(|id| (*id).to_string()).collect();
            channel
        };
        let rule = |id: &str, workspace: WorkspaceType, invites: bool| LoadedWorkspaceRule {
            id: id.to_string(),
            workspace_type: workspace,
            rule: json!({ "shouldInviteOwnersToNewChannel": invites }),
        };
        let rules = [
            rule("inviting", WorkspaceType::Slack, true),
            rule("quiet", WorkspaceType::Slack, false),
            rule("teams", WorkspaceType::MicrosoftTeams, true),
        ];
        let channels = [
            channel("C_ITS", WorkspaceType::Slack, &["INVITING"]),
            channel("C_QUIET", WorkspaceType::Slack, &["quiet"]),
            channel("C_BOTH", WorkspaceType::Slack, &["quiet", "inviting"]),
            channel("C_NOBODY_S", WorkspaceType::Slack, &[]),
            channel("C_OTHER", WorkspaceType::Slack, &["teams"]),
        ];
        let joined: Vec<&str> = channels_inviting(
            &rules,
            &channels,
            WorkspaceEventType::Monitor,
            WorkspaceInviteReason::Owners,
        )
        .into_iter()
        .map(|channel| channel.id.as_str())
        .collect();
        assert_eq!(joined, ["C_ITS", "C_BOTH"]);
    }
}
