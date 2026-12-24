//! Approving and dismissing OneUptime AI's fixes from Slack and Microsoft Teams (Node's
//! `Utils/Workspace/WorkspaceRemediationActions.ts`, `#15545`).
//!
//! Implements [`RemediationApprovalPresses`] from `ou-notifications` so both Slack and Microsoft
//! Teams route presses through the same permission checks ([`super::approval::Person`]), plan
//! fingerprint & step guards, two-person approval rules, execution dispatch, and in-place
//! updates of kept `WorkspaceLiveMessage` copies ([`super::chat_message::refresh_kept_messages`]).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceType};
use ou_db_pg::{DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_notifications::remediation_approval::{
    RemediationApprovalDialog, RemediationApprovalPresses, RemediationPress,
    RemediationPressOutcome, BUTTON_APPROVE, BUTTON_APPROVE_AND_RUN, BUTTON_CANCEL, DIALOG_TITLE,
    DISMISS_REMEDIATION, SUBMIT_APPROVE_REMEDIATION, VIEW_APPROVE_REMEDIATION,
};
use ou_notifications::workspace_message_time;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::remediation::{
    approve_and_execute_suggestion_pg, compute_approval_step, determine_approvals_needed,
    is_valid_plan_fingerprint, post_remediation_feed_with_feeds, record_feeds_for_remediation,
    PLAN_CHANGED_MESSAGE,
};

use super::approval::{Approver, Decision, Person};
use super::chat_message::{
    approval_step_changed_message, decode_action_value, describe_approval, describe_approval_parts,
    encode_action_value, fix_fingerprint, read_person_name, read_two_approvals_rule,
    refresh_kept_messages, RemediationApprovalStep, RemediationChatApprovals, RemediationChatFix,
    ALREADY_APPROVED_FIRST_CHAT_MESSAGE,
};
use super::command_plan::CommandPlan;
use super::mcp_plan::McpCallPlan;
use super::suggestion::{Subject, SuggestionStatus, SuggestionType};
use super::track_record::TrackRecord;
use super::DEFAULT_PRODUCT_NAME;

/// Live PostgreSQL-backed [`RemediationApprovalPresses`] wired by `ou-app` into
/// `NotificationRouterState`.
#[derive(Clone)]
pub struct AiRemediationApprovalPresses {
    pool: PgPool,
    service: Arc<PgService>,
    messaging: Arc<dyn WorkspaceMessaging>,
    dashboard_url: Option<String>,
    product_name: String,
}

impl fmt::Debug for AiRemediationApprovalPresses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiRemediationApprovalPresses")
            .field("product_name", &self.product_name)
            .field("has_dashboard_url", &self.dashboard_url.is_some())
            .finish_non_exhaustive()
    }
}

impl AiRemediationApprovalPresses {
    /// Builds a remediation chat approval handler backed by `pool`, `service`, and `messaging`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        messaging: Arc<dyn WorkspaceMessaging>,
        dashboard_url: Option<String>,
        product_name: Option<String>,
    ) -> Self {
        Self {
            pool,
            service,
            messaging,
            dashboard_url: dashboard_url
                .map(|u| u.trim().trim_end_matches('/').to_owned())
                .filter(|u| !u.is_empty()),
            product_name: product_name
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| DEFAULT_PRODUCT_NAME.to_owned()),
        }
    }

    /// Why a press on a message about a fix did nothing: the fix no longer runs what the message
    /// showed, so what the person read is not what they would approve (`getFixChangedSinceMessage`).
    fn changed_since_message(&self) -> String {
        format!(
            "This fix changed after the message you pressed was posted, so nothing was done. Open it in {} to see what it runs now.",
            self.product_name
        )
    }

    /// What somebody is told who may not decide about a fix, or of whom that could not be checked.
    fn refusal_message(&self, error: DbError) -> String {
        match error {
            DbError::NotAuthorized(msg)
            | DbError::Forbidden(msg)
            | DbError::BadData(msg)
            | DbError::NotFound(msg) => msg,
            _ => format!(
                "{} could not check what you may do in this project. Please try again in a minute.",
                self.product_name
            ),
        }
    }

    async fn read_fix_row(&self, project_id: Uuid, suggestion_id: Uuid) -> Option<LoadedFix> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "incidentId", "alertId", "aiRunId", "status",
                      "suggestionType", "commandPlan", "mcpToolCallPlan",
                      "runbookId", "runbookNameSnapshot", "runbookTrackRecord",
                      "verificationWindowMinutes",
                      "approvedByUserId", "approvedAt",
                      "firstApprovedByUserId", "firstApprovedAt", "firstApprovedPlanFingerprint",
                      "dismissedByUserId", "dismissedAt"
               FROM "AutoRemediationSuggestion"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(suggestion_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()??;

        let status_raw: String = row.try_get("status").unwrap_or_default();
        let status = SuggestionStatus::from_value(&status_raw)?;
        let type_raw: Option<String> = row.try_get("suggestionType").ok().flatten();
        let suggestion_type = type_raw
            .as_deref()
            .and_then(SuggestionType::from_value)
            .unwrap_or(SuggestionType::Runbook);
        let raw_command_plan: Option<Value> = row.try_get("commandPlan").ok().flatten();
        let raw_mcp_tool_call_plan: Option<Value> = row.try_get("mcpToolCallPlan").ok().flatten();
        let runbook_id: Option<Uuid> = row.try_get("runbookId").ok().flatten();
        let runbook_name: Option<String> = row.try_get("runbookNameSnapshot").ok().flatten();
        let runbook_track_raw: Option<Value> = row.try_get("runbookTrackRecord").ok().flatten();
        let incident_id: Option<Uuid> = row.try_get("incidentId").ok().flatten();
        let alert_id: Option<Uuid> = row.try_get("alertId").ok().flatten();
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").ok().flatten();
        let verification_window_minutes: Option<i32> =
            row.try_get("verificationWindowMinutes").ok().flatten();

        let fix = RemediationChatFix {
            suggestion_id,
            project_id,
            incident_id,
            alert_id,
            suggestion_type,
            command_plan: CommandPlan::parse(raw_command_plan.as_ref()),
            raw_command_plan,
            mcp_tool_call_plan: McpCallPlan::parse(raw_mcp_tool_call_plan.as_ref()),
            raw_mcp_tool_call_plan,
            runbook_id,
            runbook_name,
            runbook_track_record: runbook_track_raw.as_ref().and_then(TrackRecord::parse),
            verification_window_minutes,
            approvals_needed: 1,
        };

        Some(LoadedFix {
            fix,
            status,
            ai_run_id,
            approved_by_user_id: row.try_get("approvedByUserId").ok().flatten(),
            approved_at: row.try_get("approvedAt").ok().flatten(),
            first_approved_by_user_id: row.try_get("firstApprovedByUserId").ok().flatten(),
            first_approved_plan_fingerprint: row
                .try_get("firstApprovedPlanFingerprint")
                .ok()
                .flatten(),
            dismissed_by_user_id: row.try_get("dismissedByUserId").ok().flatten(),
            dismissed_at: row.try_get("dismissedAt").ok().flatten(),
        })
    }

    async fn get_fix_approvals(&self, loaded: &LoadedFix) -> RemediationChatApprovals {
        if loaded.fix.suggestion_type == SuggestionType::Runbook {
            return RemediationChatApprovals {
                needed: 1,
                has_first_approval: false,
                first_approver_name: None,
                step: RemediationApprovalStep::Only,
            };
        }
        let two_on = read_two_approvals_rule(&self.pool, loaded.fix.project_id).await;
        let needed = determine_approvals_needed(
            two_on,
            loaded.fix.suggestion_type.as_str(),
            loaded.fix.raw_command_plan.as_ref(),
        );
        let fp = fix_fingerprint(&loaded.fix);
        let first_str = loaded.first_approved_by_user_id.map(|u| u.to_string());
        let step_str = compute_approval_step(
            needed,
            &fp,
            first_str.as_deref(),
            loaded.first_approved_plan_fingerprint.as_deref(),
        );
        let step =
            RemediationApprovalStep::decode(&step_str).unwrap_or(RemediationApprovalStep::Only);
        match &step {
            RemediationApprovalStep::Only => RemediationChatApprovals {
                needed: 1,
                has_first_approval: false,
                first_approver_name: None,
                step,
            },
            RemediationApprovalStep::First => RemediationChatApprovals {
                needed: 2,
                has_first_approval: false,
                first_approver_name: None,
                step,
            },
            RemediationApprovalStep::Second {
                first_approved_by_user_id,
            } => {
                let first_name = match Uuid::try_parse(first_approved_by_user_id) {
                    Ok(uid) => read_person_name(&self.pool, uid).await,
                    Err(_) => None,
                };
                RemediationChatApprovals {
                    needed: 2,
                    has_first_approval: true,
                    first_approver_name: first_name,
                    step,
                }
            }
        }
    }

    async fn get_late_press_answer(&self, loaded: &LoadedFix) -> Option<(String, String)> {
        match loaded.status {
            SuggestionStatus::Suggested => None,
            SuggestionStatus::Approved => Some(
                self.decided_answer("approved", loaded.approved_by_user_id, loaded.approved_at)
                    .await,
            ),
            SuggestionStatus::Dismissed => Some(
                self.decided_answer(
                    "dismissed",
                    loaded.dismissed_by_user_id,
                    loaded.dismissed_at,
                )
                .await,
            ),
            SuggestionStatus::AutoExecuted => {
                let text = format!("{} AI already made this fix on its own", self.product_name);
                let markdown = FeedMarkdown::template(
                    &["✅ ", " AI already made this fix on its own."],
                    &[MarkdownArg::Text(&self.product_name)],
                )
                .into_string();
                Some((markdown, text))
            }
            _ => {
                let subject = fix_subject_words(loaded.fix.incident_id, loaded.fix.alert_id);
                let start = capitalize_first(subject);
                let markdown = FeedMarkdown::template(
                    &[
                        "This fix no longer waits for approval, so nothing was done. ",
                        " in ",
                        " says what came of it.",
                    ],
                    &[
                        MarkdownArg::Text(&start),
                        MarkdownArg::Text(&self.product_name),
                    ],
                )
                .into_string();
                Some((markdown, "This fix no longer waits for approval".to_owned()))
            }
        }
    }

    async fn decided_answer(
        &self,
        verb: &str,
        user_id: Option<Uuid>,
        at: Option<DateTime<Utc>>,
    ) -> (String, String) {
        let name = match user_id {
            Some(uid) => read_person_name(&self.pool, uid).await,
            None => None,
        };
        let mark = if verb == "approved" { "✅ " } else { "" };
        let markdown = match (name.as_deref(), at) {
            (Some(person), Some(when)) => {
                let time = workspace_message_time::time(when).to_string();
                FeedMarkdown::builder()
                    .lit(mark)
                    .lit("This fix was already ")
                    .lit(verb)
                    .lit(" by **")
                    .text(person)
                    .lit("** at ")
                    .lit(&time)
                    .lit(".")
                    .build()
                    .into_string()
            }
            (Some(person), None) => FeedMarkdown::builder()
                .lit(mark)
                .lit("This fix was already ")
                .lit(verb)
                .lit(" by **")
                .text(person)
                .lit("**.")
                .build()
                .into_string(),
            (None, _) => format!("{mark}This fix was already {verb}."),
        };
        let text = match name {
            Some(person) => format!("This fix was already {verb} by {person}"),
            None => format!("This fix was already {verb}"),
        };
        (markdown, text)
    }

    async fn read_subject_header(&self, loaded: &LoadedFix) -> (String, Option<String>) {
        if let Some(inc_id) = loaded.fix.incident_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT "title", "incidentNumber", "incidentNumberWithPrefix"
                   FROM "Incident"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .bind(loaded.fix.project_id)
            .fetch_optional(&self.pool)
            .await
            {
                let title: Option<String> = row.try_get("title").ok().flatten();
                let prefixed: Option<String> =
                    row.try_get("incidentNumberWithPrefix").ok().flatten();
                let num: Option<i64> = row.try_get("incidentNumber").ok().flatten();
                let number = prefixed
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| num.map(|n| format!("#{n}")));
                let name = match number {
                    Some(n) => format!("Incident {n}"),
                    None => "Incident".to_owned(),
                };
                return (name, title.filter(|s| !s.trim().is_empty()));
            }
        }
        if let Some(al_id) = loaded.fix.alert_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT "title", "alertNumber", "alertNumberWithPrefix"
                   FROM "Alert"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(al_id)
            .bind(loaded.fix.project_id)
            .fetch_optional(&self.pool)
            .await
            {
                let title: Option<String> = row.try_get("title").ok().flatten();
                let prefixed: Option<String> = row.try_get("alertNumberWithPrefix").ok().flatten();
                let num: Option<i64> = row.try_get("alertNumber").ok().flatten();
                let number = prefixed
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| num.map(|n| format!("#{n}")));
                let name = match number {
                    Some(n) => format!("Alert {n}"),
                    None => "Alert".to_owned(),
                };
                return (name, title.filter(|s| !s.trim().is_empty()));
            }
        }
        ("The fix".to_owned(), None)
    }

    fn not_found_outcome(&self) -> RemediationPressOutcome {
        let msg = format!(
            "This fix is no longer in {}. It may have been deleted.",
            self.product_name
        );
        plain_answer(msg)
    }

    async fn build_dialog(&self, loaded: &LoadedFix) -> RemediationApprovalDialog {
        let (subject_name, subject_title) = self.read_subject_header(loaded).await;
        let approvals = self.get_fix_approvals(loaded).await;
        let markdown = describe_approval(
            &loaded.fix,
            &subject_name,
            subject_title.as_deref(),
            self.dashboard_url.as_deref(),
            Some(&approvals),
            &self.product_name,
        )
        .into_string();
        let teams_parts = describe_approval_parts(
            &loaded.fix,
            &subject_name,
            subject_title.as_deref(),
            WorkspaceType::MicrosoftTeams,
            self.dashboard_url.as_deref(),
            Some(&approvals),
            &self.product_name,
        )
        .into_iter()
        .map(ou_markdown::MarkdownText::into_string)
        .collect();
        let submit_title = if approvals.needed > 1 && !approvals.has_first_approval {
            BUTTON_APPROVE
        } else {
            BUTTON_APPROVE_AND_RUN
        };
        let value = encode_action_value(
            loaded.fix.suggestion_id,
            &fix_fingerprint(&loaded.fix),
            Some(&approvals.step.encode()),
        );
        RemediationApprovalDialog {
            title: DIALOG_TITLE.to_owned(),
            markdown,
            teams_parts,
            submit_title: submit_title.to_owned(),
            cancel_title: BUTTON_CANCEL.to_owned(),
            value,
        }
    }
}

struct LoadedFix {
    fix: RemediationChatFix,
    status: SuggestionStatus,
    ai_run_id: Option<Uuid>,
    approved_by_user_id: Option<Uuid>,
    approved_at: Option<DateTime<Utc>>,
    first_approved_by_user_id: Option<Uuid>,
    first_approved_plan_fingerprint: Option<String>,
    dismissed_by_user_id: Option<Uuid>,
    dismissed_at: Option<DateTime<Utc>>,
}

impl LoadedFix {
    fn subject(&self) -> Option<Subject> {
        self.fix
            .incident_id
            .map(Subject::Incident)
            .or_else(|| self.fix.alert_id.map(Subject::Alert))
    }
}

fn plain_answer(text: String) -> RemediationPressOutcome {
    let markdown = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&text)]).into_string();
    RemediationPressOutcome::Answer {
        markdown,
        text,
        log_button_action: None,
        incident_id: None,
        alert_id: None,
    }
}

/// What is said when a fix could not be approved for a reason of the server's own, which goes to
/// its log.
fn could_not_approve(suggestion_id: Uuid, error: &str) -> RemediationPressOutcome {
    tracing::error!(%suggestion_id, %error, "could not approve remediation suggestion from chat");
    plain_answer("Could not approve this fix right now. Please try again in a minute.".to_owned())
}

fn fix_subject_words(incident_id: Option<Uuid>, alert_id: Option<Uuid>) -> &'static str {
    if incident_id.is_some() {
        "the incident"
    } else if alert_id.is_some() {
        "the alert"
    } else {
        "its incident or alert"
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

#[async_trait]
impl RemediationApprovalPresses for AiRemediationApprovalPresses {
    async fn press(&self, press: RemediationPress<'_>) -> RemediationPressOutcome {
        let Some(value) = decode_action_value(press.value) else {
            return plain_answer(format!(
                "This button does not name a fix {} knows. Open the incident or alert in {} instead.",
                self.product_name, self.product_name
            ));
        };

        let Some(loaded) = self
            .read_fix_row(press.member.project_id, value.suggestion_id)
            .await
        else {
            return self.not_found_outcome();
        };

        let decision = if press.action_id == DISMISS_REMEDIATION {
            Decision::Dismiss
        } else {
            Decision::Approve
        };
        let person = Person {
            service: &self.service,
            props: &press.member.props,
        };
        if let Err(err) = person
            .assert_may_decide(
                decision,
                press.member.project_id,
                value.suggestion_id,
                loaded.subject(),
            )
            .await
        {
            return plain_answer(self.refusal_message(err));
        }
        if decision == Decision::Approve {
            if let Some(plan) = loaded.fix.command_plan.as_ref() {
                if let Err(err) = person
                    .assert_may_change_what(press.member.project_id, plan)
                    .await
                {
                    return plain_answer(self.refusal_message(err));
                }
            }
            if let (SuggestionType::Runbook, Some(runbook)) =
                (loaded.fix.suggestion_type, loaded.fix.runbook_id)
            {
                if let Err(err) = person
                    .assert_may_run(press.member.project_id, runbook)
                    .await
                {
                    return plain_answer(self.refusal_message(err));
                }
            }
        }

        if let Some((markdown, text)) = self.get_late_press_answer(&loaded).await {
            return RemediationPressOutcome::Answer {
                markdown,
                text,
                log_button_action: None,
                incident_id: None,
                alert_id: None,
            };
        }

        if press.action_id != DISMISS_REMEDIATION
            && loaded.first_approved_by_user_id == Some(press.member.user_id)
        {
            let approvals = self.get_fix_approvals(&loaded).await;
            if let RemediationApprovalStep::Second {
                first_approved_by_user_id,
            } = &approvals.step
            {
                if first_approved_by_user_id.eq_ignore_ascii_case(&press.member.user_id.to_string())
                {
                    return RemediationPressOutcome::Answer {
                        markdown: FeedMarkdown::template(
                            &["", ""],
                            &[MarkdownArg::Text(ALREADY_APPROVED_FIRST_CHAT_MESSAGE)],
                        )
                        .into_string(),
                        text: "You already approved this fix".to_owned(),
                        log_button_action: None,
                        incident_id: None,
                        alert_id: None,
                    };
                }
            }
        }

        match press.action_id {
            VIEW_APPROVE_REMEDIATION => {
                let dialog = self.build_dialog(&loaded).await;
                RemediationPressOutcome::Dialog(dialog)
            }
            SUBMIT_APPROVE_REMEDIATION => {
                let approver = Approver::Person(person);
                match approve_and_execute_suggestion_pg(
                    &self.pool,
                    press.member.project_id,
                    value.suggestion_id,
                    approver,
                    Some(&value.fingerprint),
                    value.approval_step.as_deref(),
                    press.workspace_type.as_str(),
                )
                .await
                {
                    Ok(outcome) => {
                        refresh_kept_messages(
                            &self.pool,
                            self.messaging.as_ref(),
                            self.dashboard_url.as_deref(),
                            &self.product_name,
                            press.member.project_id,
                            value.suggestion_id,
                        )
                        .await;
                        if outcome.is_waiting_for_second_approval {
                            RemediationPressOutcome::Answer {
                                markdown: "✅ You approved this fix first. It holds a riskier change, so it runs once someone else approves it too.".to_owned(),
                                text: "You approved this fix first. It runs once someone else approves it too".to_owned(),
                                log_button_action: Some("approve_remediation"),
                                incident_id: loaded.fix.incident_id,
                                alert_id: loaded.fix.alert_id,
                            }
                        } else {
                            let subject =
                                fix_subject_words(loaded.fix.incident_id, loaded.fix.alert_id);
                            let markdown = FeedMarkdown::template(
                                &[
                                    "✅ You approved this fix. ",
                                    " AI is making it now, and ",
                                    " in ",
                                    " shows how it goes.",
                                ],
                                &[
                                    MarkdownArg::Text(&self.product_name),
                                    MarkdownArg::Text(subject),
                                    MarkdownArg::Text(&self.product_name),
                                ],
                            )
                            .into_string();
                            RemediationPressOutcome::Answer {
                                markdown,
                                text: "You approved this fix".to_owned(),
                                log_button_action: Some("approve_remediation"),
                                incident_id: loaded.fix.incident_id,
                                alert_id: loaded.fix.alert_id,
                            }
                        }
                    }
                    Err((http::StatusCode::INTERNAL_SERVER_ERROR, error)) => {
                        could_not_approve(value.suggestion_id, &error)
                    }
                    Err((status, msg)) => {
                        if status == http::StatusCode::CONFLICT
                            && msg.starts_with("Approval step changed")
                        {
                            if let Some(fresh) = self
                                .read_fix_row(press.member.project_id, value.suggestion_id)
                                .await
                            {
                                let approvals = self.get_fix_approvals(&fresh).await;
                                let changed = approval_step_changed_message(
                                    &approvals.step,
                                    approvals.first_approver_name.as_deref(),
                                );
                                return plain_answer(changed);
                            }
                        }
                        if msg == PLAN_CHANGED_MESSAGE {
                            return plain_answer(self.changed_since_message());
                        }
                        plain_answer(msg)
                    }
                }
            }
            DISMISS_REMEDIATION => {
                let current_fp = fix_fingerprint(&loaded.fix);
                if !is_valid_plan_fingerprint(&value.fingerprint) || value.fingerprint != current_fp
                {
                    return plain_answer(self.changed_since_message());
                }
                let now = Utc::now();
                let res = sqlx::query(
                    r#"UPDATE "AutoRemediationSuggestion"
                       SET "status" = 'Dismissed',
                           "dismissedByUserId" = $1,
                           "dismissedAt" = $2,
                           "updatedAt" = $2,
                           "version" = "version" + 1
                       WHERE "_id" = $3
                         AND "projectId" = $4
                         AND "status" = 'Suggested'
                         AND "deletedAt" IS NULL"#,
                )
                .bind(press.member.user_id)
                .bind(now)
                .bind(value.suggestion_id)
                .bind(press.member.project_id)
                .execute(&self.pool)
                .await;

                match res {
                    Ok(done) if done.rows_affected() > 0 => {
                        let place = match press.workspace_type {
                            WorkspaceType::Slack => " from Slack",
                            WorkspaceType::MicrosoftTeams => " from Microsoft Teams",
                            WorkspaceType::Mattermost => " from Mattermost",
                            WorkspaceType::Matrix => " from Matrix",
                        };
                        let feeds = record_feeds_for_remediation(
                            self.dashboard_url.as_deref(),
                            Some(&self.messaging),
                        );
                        let _ = post_remediation_feed_with_feeds(
                            &self.pool,
                            &feeds,
                            press.member.project_id,
                            loaded.fix.incident_id,
                            loaded.fix.alert_id,
                            loaded.ai_run_id,
                            &format!("**Auto-remediation suggestion dismissed{place}.**"),
                            now,
                        )
                        .await;
                        refresh_kept_messages(
                            &self.pool,
                            self.messaging.as_ref(),
                            self.dashboard_url.as_deref(),
                            &self.product_name,
                            press.member.project_id,
                            value.suggestion_id,
                        )
                        .await;
                        let subject =
                            fix_subject_words(loaded.fix.incident_id, loaded.fix.alert_id);
                        let markdown = FeedMarkdown::template(
                            &[
                                "You dismissed this fix. ",
                                " AI will not run it, and ",
                                " in ",
                                " keeps what it proposed.",
                            ],
                            &[
                                MarkdownArg::Text(&self.product_name),
                                MarkdownArg::Text(subject),
                                MarkdownArg::Text(&self.product_name),
                            ],
                        )
                        .into_string();
                        RemediationPressOutcome::Answer {
                            markdown,
                            text: "You dismissed this fix".to_owned(),
                            log_button_action: Some("dismiss_remediation"),
                            incident_id: loaded.fix.incident_id,
                            alert_id: loaded.fix.alert_id,
                        }
                    }
                    Ok(_) => {
                        if let Some(fresh) = self
                            .read_fix_row(press.member.project_id, value.suggestion_id)
                            .await
                        {
                            if let Some((markdown, text)) = self.get_late_press_answer(&fresh).await
                            {
                                return RemediationPressOutcome::Answer {
                                    markdown,
                                    text,
                                    log_button_action: None,
                                    incident_id: None,
                                    alert_id: None,
                                };
                            }
                        }
                        plain_answer(
                            "This fix no longer waits for approval, so nothing was done."
                                .to_owned(),
                        )
                    }
                    Err(error) => {
                        tracing::error!(
                            suggestion_id = %value.suggestion_id,
                            %error,
                            "could not dismiss remediation suggestion from chat"
                        );
                        plain_answer(
                            "Could not dismiss this fix right now. Please try again in a minute."
                                .to_owned(),
                        )
                    }
                }
            }
            _ => plain_answer("Unsupported remediation action.".to_owned()),
        }
    }
}

#[cfg(test)]
#[path = "chat_actions_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "chat_actions_coverage_tests.rs"]
mod coverage_tests;
