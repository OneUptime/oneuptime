//! Event-specific notification dispatch handlers on `Notifier`.

use super::delivery::AiHoldWork;
use super::messages::*;
use super::*;
use crate::security_block_destinations::find_for_project;
use crate::security_case_ai_hold_words::{
    build_ai_hold_alert_markdown, build_ai_hold_resolved_lines, build_ai_hold_resolved_markdown,
    describe_ai_hold_asked, describe_ai_hold_done, describe_ai_hold_end, held_minutes,
    is_ai_hold_alerting, is_ai_hold_handed_off, is_response_step_of_kind,
    read_step_check_sentence_from_evidence, word_step_check_sentence, AiHoldAction, AiHoldBlock,
    DescribeAiHoldEndInput,
};
use crate::security_case_targets::{
    describe_target_duration, minutes_left, read_target, CaseTarget, PriorityTargets,
    TargetAlertKind, TargetState,
};
use crate::security_case_values::{CaseValues, NotificationChoice, StateRow};
use crate::security_data_hooks::common::table;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    PlaybookApproval, PlaybookApprovalEmailEvidence, WorkspaceUpdateKind,
};
use ou_i18n::to_reader_language;
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::{GRAY_500, RED_500, YELLOW_500};
use ou_model_hooks::security_playbook::playbook_action;
use ou_model_hooks::security_playbook_steps::parse_steps;
use ou_notifications::playbook_approval::{
    acts_on_entities, undo_action_of, ApprovalEvidence, ApprovalTargetView, ApprovalWords,
};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use serde_json::Value;
use sqlx::Row;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

impl<'a> Notifier<'a> {
    // ---------- A case at somebody's priority ----------

    pub(super) async fn notify_priority_reached(
        &self,
        ids: CaseIds,
        actor: Option<Uuid>,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        // Held while OneUptime AI responds first: its end tells people, or does not.
        if case.ai_hold_outcome.as_deref() == Some("Holding") {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        // What people were told before this notice: an earlier try of it marked the case already.
        let marked = self.notice.marked();
        let told_before = marked.map_or(case.notified_priority_id, |marked| marked.before);
        // Its hold ended, and nobody was told about the case yet: as the end calls for.
        if case
            .ai_hold_outcome
            .as_deref()
            .is_some_and(|o| !o.is_empty())
            && told_before.is_none()
        {
            return self.notify_ai_hold_ended(&case, &values, actor).await;
        }
        let Some(priority_now) = values.priority(case.priority_id).cloned() else {
            return Ok(Vec::new());
        };
        if values.is_closed(case.status_id) {
            return Ok(Vec::new());
        }
        // A further try is still about the rise it marked, unless the case has come down since.
        let priority = marked
            .and_then(|marked| values.priority(Some(marked.at)).cloned())
            .filter(|marked| values.is_more_urgent(Some(priority_now.id), Some(marked.id)))
            .unwrap_or(priority_now);
        // A priority the project no longer has reads as nothing told yet.
        let notified_priority = values.priority(told_before).map(|p| p.id);
        if !values.is_more_urgent(Some(priority.id), notified_priority) {
            return Ok(Vec::new());
        }
        // Told about at no priority yet: news of a case that just opened.
        let now = Utc::now();
        let is_new = told_before.is_none()
            && case
                .created_at
                .is_some_and(|created| (now - created).num_milliseconds() < NEW_CASE_WINDOW_MS);
        let facts = self.facts(&case, &values).await?;

        // Whose chosen priority the case reaches now, and not before.
        let members: Vec<Recipient> = self
            .project_members(ids.project_id)
            .await?
            .into_iter()
            .filter(|member| actor != Some(member.user_id))
            .collect();
        let settings = self
            .settings(ids.project_id, EVENT_SECURITY_CASE_OPENED, &members)
            .await?;
        let default_minimum = values.notification_minimum(None);
        let mut minimums: HashMap<Uuid, StateRow> = HashMap::new();
        let mut reached = Vec::new();
        for member in members {
            let setting = settings.get(&member.user_id);
            // Someone who switched every channel off is not asked about.
            if setting.is_some_and(|s| !s.has_channel_on) {
                continue;
            }
            let Some(minimum) =
                values.notification_minimum(setting.and_then(|s| s.minimum_priority_id))
            else {
                continue;
            };
            if values.reaches_notification_priority_now(
                Some(priority.id),
                notified_priority,
                Some(minimum.id),
            ) {
                minimums.insert(member.user_id, minimum);
                reached.push(member);
            }
        }
        let readers = self.who_can_read(ids, reached, &[]).await;
        if !self.marks_as_told(&case, priority.id).await? {
            return Ok(Vec::new());
        }
        let telling = self
            .start_telling(&facts, readers, None, None, None, |recipient| {
                let choice = minimums
                    .get(&recipient.user_id)
                    .or(default_minimum.as_ref())
                    .map_or_else(
                        || NotificationChoice {
                            name: priority.name.clone(),
                            kind: crate::security_case_values::NotificationChoiceKind::AndAbove,
                        },
                        |minimum| values.notification_choice(minimum),
                    );
                priority_reached_message(&facts, is_new, &choice, None)
            })
            .await;
        let headline = if is_new {
            FeedMarkdown::builder()
                .lit("🛡️ **New ")
                .text(&priority.name)
                .lit(" security case**")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("🚩 **Security case is now ")
                .text(&priority.name)
                .lit("**")
                .build()
        };
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::PriorityReached],
            channel_markdown(&headline, &facts),
            if is_new {
                format!(
                    "New {} security case {}: {}",
                    priority.name, facts.number, facts.title
                )
            } else {
                format!(
                    "Security case {} is now {}: {}",
                    facts.number, priority.name, facts.title
                )
            },
        )
        .await;
        let feed = |count: &str| {
            if is_new {
                feed_line(
                    &[("🔔 Notified ", count), (" of this new **", &priority.name)],
                    "** case.",
                )
            } else {
                feed_line(
                    &[
                        ("🔔 Notified ", count),
                        (" that this case is now **", &priority.name),
                    ],
                    "**.",
                )
            }
        };
        self.finish_telling(&facts, telling, feed, GRAY_500).await
    }

    /// Marks `case` as told at `priority`, unless an earlier try of this notice did, in one
    /// compare-and-set from what was read: of two workers handed the same rise, one tells people
    /// and the other finds nothing new. Everything the notice needs is read before.
    async fn marks_as_told(&self, case: &CaseRow, priority: Uuid) -> Result<bool, String> {
        if self.notice.marked().is_some() {
            return Ok(true);
        }
        let marked = self.notice.mark(self.pool(), case, priority).await;
        marked.map_err(|e| format!("The case could not be marked as told: {e}"))
    }

    // ---------- End of OneUptime AI's hold of a case ----------

    pub(super) async fn notify_ai_hold_ended(
        &self,
        case: &CaseRow,
        values: &CaseValues,
        actor: Option<Uuid>,
    ) -> Result<Vec<Recipient>, String> {
        let outcome = case.ai_hold_outcome.as_deref().unwrap_or_default();
        let Some(priority) = values.priority(case.priority_id).cloned() else {
            return Ok(Vec::new());
        };
        let facts = self.facts(case, values).await?;
        let ids = facts.ids();
        let is_resolved = outcome == "Resolved";
        let work = self.read_ai_hold_work(ids, is_resolved).await?;
        let is_closed = values.is_closed(case.status_id);

        if is_resolved {
            if !self.marks_as_told(case, priority.id).await? {
                return Ok(Vec::new());
            }
            let until = if is_closed {
                case.moments.closed_at
            } else {
                case.moments.contained_at
            };
            let took_ms = until
                .zip(case.created_at)
                .map(|(end, start)| (end - start).num_milliseconds());
            let lines = build_ai_hold_resolved_lines(
                &self.ai_name,
                &facts.number,
                case.ai_took_case_at.is_some(),
                is_closed,
                took_ms,
                &work.blocks,
                &work.destinations,
                &work.actions,
                work.is_nothing_through,
            );
            let headline = build_ai_hold_resolved_markdown(&lines);
            self.post_to_channels(
                &facts,
                vec![WorkspaceUpdateKind::PriorityReached],
                channel_markdown(&headline, &facts),
                lines.headline,
            )
            .await;
            return Ok(Vec::new());
        }

        let person_name = match case.ai_hold_ended_by_user_id {
            Some(user_id) => self.actor_name(user_id).await?,
            None => None,
        };
        let asked = describe_ai_hold_asked(&work.actions);
        let reason = describe_ai_hold_end(&DescribeAiHoldEndInput {
            outcome,
            ai_name: &self.ai_name,
            hand_off_reason: case.ai_hand_off_reason.as_deref(),
            asked: (!asked.is_empty()).then_some(asked.as_str()),
            ai_verdict: case.ai_verdict.as_deref(),
            held_minutes: held_minutes(case.created_at, case.ai_hold_ended_at),
            priority_name: Some(&priority.name),
            person_name: person_name.as_deref(),
        });
        let done = describe_ai_hold_done(&work.actions);
        let notification_text = format!(
            "New {} security case {}: {}",
            priority.name, facts.number, facts.title
        );

        if outcome == "TakenByPerson" {
            if !self.marks_as_told(case, priority.id).await? {
                return Ok(Vec::new());
            }
            let headline = FeedMarkdown::builder()
                .lit("🛡️ **New ")
                .text(&priority.name)
                .lit(" security case.** ")
                .text(&reason)
                .build();
            self.post_to_channels(
                &facts,
                vec![WorkspaceUpdateKind::PriorityReached],
                channel_markdown(&headline, &facts),
                notification_text,
            )
            .await;
            return Ok(Vec::new());
        }

        if !is_ai_hold_alerting(Some(outcome)) || is_closed {
            self.marks_as_told(case, priority.id).await?;
            return Ok(Vec::new());
        }

        let is_handed_off = is_ai_hold_handed_off(Some(outcome));
        let mut not_to_tell = HashSet::new();
        if let Some(a) = actor {
            not_to_tell.insert(a);
        }
        if let Some(ended_by) = case.ai_hold_ended_by_user_id {
            not_to_tell.insert(ended_by);
        }

        let (watchers, minimums) = self
            .priority_watchers(ids.project_id, case.priority_id, values)
            .await?;
        let watcher_ids: HashSet<Uuid> = watchers.iter().map(|p| p.user_id).collect();
        let default_minimum = values.notification_minimum(None);
        let eligible_watchers: Vec<Recipient> = watchers
            .into_iter()
            .filter(|p| !not_to_tell.contains(&p.user_id))
            .collect();
        let watching = self.who_can_read(ids, eligible_watchers, &[]).await;
        let on_case: Vec<Recipient> = if is_handed_off {
            self.people_on_case(case)
                .await?
                .into_iter()
                .filter(|p| !not_to_tell.contains(&p.user_id) && !watcher_ids.contains(&p.user_id))
                .collect()
        } else {
            Vec::new()
        };
        let on_case = self.who_can_read(ids, on_case, &[]).await;
        if !self.marks_as_told(case, priority.id).await? {
            return Ok(Vec::new());
        }
        let ai_hold_notice = AiHoldNotice {
            reason: reason.clone(),
            done: done.clone(),
        };
        let watchers_told = self
            .start_telling(&facts, watching, None, None, None, |recipient| {
                let choice = minimums
                    .get(&recipient.user_id)
                    .or(default_minimum.as_ref())
                    .map_or_else(
                        || NotificationChoice {
                            name: priority.name.clone(),
                            kind: crate::security_case_values::NotificationChoiceKind::AndAbove,
                        },
                        |minimum| values.notification_choice(minimum),
                    );
                priority_reached_message(&facts, true, &choice, Some(&ai_hold_notice))
            })
            .await;

        let on_case_told = self
            .start_telling(&facts, on_case, None, None, None, |_| {
                ai_handed_off_message(&facts, &reason, true, &self.ai_name)
            })
            .await;

        let update_kinds = if is_handed_off {
            vec![
                WorkspaceUpdateKind::PriorityReached,
                WorkspaceUpdateKind::Ai,
            ]
        } else {
            vec![WorkspaceUpdateKind::PriorityReached]
        };
        let headline = build_ai_hold_alert_markdown(&priority.name, &reason, &done);
        self.post_to_channels(
            &facts,
            update_kinds,
            channel_markdown(&headline, &facts),
            notification_text,
        )
        .await;

        let feed = |count: &str| {
            feed_line(
                &[
                    ("🔔 Notified ", count),
                    (" of this new **", &priority.name),
                    ("** case, which ", &self.ai_name),
                ],
                " held while it responded first.",
            )
        };
        self.finish_telling(&facts, watchers_told.and(on_case_told), feed, YELLOW_500)
            .await
    }

    /// What was done on a held case: `is_resolved` reads what its end tells of, too.
    pub(super) async fn read_ai_hold_work(
        &self,
        ids: CaseIds,
        is_resolved: bool,
    ) -> Result<AiHoldWork, String> {
        const AI_HOLD_ACTIONS_LIMIT: i64 = 50;
        const AI_HOLD_BLOCKS_LIMIT: i64 = 20;
        const AI_HOLD_CHECKS_LIMIT: i64 = 50;

        let mut work = AiHoldWork::default();
        let unread = |e: sqlx::Error| format!("What was done on the case could not be read: {e}");

        let rows = sqlx::query(
            r#"SELECT "kind", "status", "target", "evidence"
               FROM "SecurityCaseAiAction"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(AI_HOLD_ACTIONS_LIMIT)
        .fetch_all(self.pool())
        .await
        .map_err(unread)?;
        for row in rows {
            let Some(kind) = row
                .try_get::<Option<String>, _>("kind")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(status) = row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let evidence: Option<Value> = row.try_get("evidence").ok().flatten();
            let verdict = evidence
                .as_ref()
                .and_then(|e| e.get("verdict"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            work.actions.push(AiHoldAction {
                kind,
                status,
                target: row
                    .try_get::<Option<String>, _>("target")
                    .ok()
                    .flatten()
                    .filter(|s| !s.is_empty()),
                verdict,
            });
        }

        if !is_resolved {
            return Ok(work);
        }

        let rows = sqlx::query(
            r#"SELECT "value", "createdAt", "expiresAt"
               FROM "SecurityBlock"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(AI_HOLD_BLOCKS_LIMIT)
        .fetch_all(self.pool())
        .await
        .map_err(unread)?;
        for row in rows {
            let Some(value) = row
                .try_get::<Option<String>, _>("value")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
            let expires_at: Option<DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
            work.blocks.push(AiHoldBlock {
                value,
                created_at,
                is_until_lifted: expires_at.is_none(),
                expires_at,
            });
        }

        if !work.blocks.is_empty() {
            let found = find_for_project(&self.deps.service, ids.project_id).await;
            work.destinations = found.destinations.into_iter().map(|d| d.name).collect();
        }

        let rows = sqlx::query(
            r#"SELECT "stepKey", "state"
               FROM "SecurityCaseStepCheck"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(AI_HOLD_CHECKS_LIMIT)
        .fetch_all(self.pool())
        .await
        .map_err(unread)?;
        let requests: Vec<String> = rows
            .into_iter()
            .filter_map(|row| {
                let key = row.try_get::<Option<String>, _>("stepKey").ok().flatten()?;
                if !is_response_step_of_kind(&key, "confirm:requests") {
                    return None;
                }
                Some(
                    row.try_get::<Option<String>, _>("state")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
            })
            .collect();
        work.is_nothing_through =
            !requests.is_empty() && requests.iter().all(|state| state == "Verified");

        Ok(work)
    }

    // ---------- A case assigned ----------

    pub(super) async fn notify_assigned(
        &self,
        ids: CaseIds,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
        actor: Option<Uuid>,
        playbook_name: Option<&str>,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        // Told only while it is still theirs: a case handed on again a moment later is the next
        // person's news.
        let user_id = user_id.filter(|id| case.assigned_to_user_id == Some(*id));
        let team_id = team_id.filter(|id| case.assigned_to_team_id == Some(*id));
        if user_id.is_none() && team_id.is_none() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let team = match team_id {
            Some(team_id) => Some(self.team_name(team_id).await?),
            None => None,
        };
        let assigned_by = match (playbook_name, actor) {
            (Some(playbook), _) => Some(format!("Playbook {playbook}")),
            (None, Some(actor)) => self.actor_name(actor).await?,
            (None, None) => None,
        };
        let mut by_user: Vec<(Recipient, bool)> = Vec::new();
        let mut put = |recipient: Recipient, via_team: bool| match by_user
            .iter_mut()
            .find(|(r, _)| r.user_id == recipient.user_id)
        {
            Some(entry) => *entry = (recipient, via_team),
            None => by_user.push((recipient, via_team)),
        };
        if let Some(team_id) = team_id {
            for member in self.team_members(ids.project_id, team_id).await? {
                put(member, true);
            }
        }
        if let Some(user_id) = user_id {
            if let Some(user) = self.user(user_id).await? {
                put(user, false);
            }
        }
        if let Some(actor) = actor {
            by_user.retain(|(r, _)| r.user_id != actor);
        }
        let via_team: HashSet<Uuid> = by_user
            .iter()
            .filter(|(_, via)| *via)
            .map(|(r, _)| r.user_id)
            .collect();
        let readers = self
            .who_can_read(ids, by_user.into_iter().map(|(r, _)| r).collect(), &[])
            .await;
        let telling = self
            .start_telling(&facts, readers, None, None, None, |recipient| {
                let team_name = team
                    .as_deref()
                    .filter(|_| via_team.contains(&recipient.user_id));
                assigned_message(&facts, team_name, assigned_by.as_deref())
            })
            .await;
        let headline = FeedMarkdown::builder()
            .lit("👤 **Security case assigned to ")
            .text(&facts.assignee)
            .lit("**")
            .build();
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::Assigned],
            channel_markdown(&headline, &facts),
            format!(
                "Security case {} assigned to {}: {}",
                facts.number, facts.assignee, facts.title
            ),
        )
        .await;
        let feed = |count: &str| match &team {
            Some(team) => feed_line(
                &[
                    ("🔔 Notified ", count),
                    (" that this case is assigned to them or to **", team),
                ],
                "**.",
            ),
            None => feed_line(
                &[("🔔 Notified ", count)],
                " that this case is assigned to them.",
            ),
        };
        self.finish_telling(&facts, telling, feed, GRAY_500).await
    }

    // ---------- A response target about to be missed, or missed ----------

    pub(super) async fn notify_target_alert(
        &self,
        ids: CaseIds,
        target: CaseTarget,
        alert: TargetAlertKind,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let priority = PriorityTargets::of(values.priority(case.priority_id));
        let now = Utc::now();
        // Read again as it is now: a case taken on, contained or closed since the check, or
        // whose due time moved with its priority, is not news.
        let reading = read_target(&case.moments, target, &priority, now);
        let still_due = match alert {
            TargetAlertKind::Missed => reading.state == TargetState::Missed,
            TargetAlertKind::AtRisk => reading.state == TargetState::AtRisk,
        };
        let Some(due_at) = reading.due_at.filter(|_| still_due) else {
            return Ok(Vec::new());
        };
        let facts = self.facts(&case, &values).await?;

        // The people on the case: its assignee, and its team's members.
        let team = match case.assigned_to_team_id {
            Some(team_id) => Some(self.team_name(team_id).await?),
            None => None,
        };
        let mut via_team: HashSet<Uuid> = HashSet::new();
        let mut on_case: Vec<Recipient> = Vec::new();
        if let Some(team_id) = case.assigned_to_team_id {
            for member in self.team_members(ids.project_id, team_id).await? {
                via_team.insert(member.user_id);
                on_case.push(member);
            }
        }
        if let Some(user_id) = case.assigned_to_user_id {
            if let Some(assignee) = self.user(user_id).await? {
                via_team.remove(&assignee.user_id);
                on_case.push(assignee);
            }
        }
        let mut is_on_case = true;
        let mut minimums: HashMap<Uuid, StateRow> = HashMap::new();
        let readers = if on_case.is_empty() {
            // Nobody on it: the people told about cases at its priority.
            is_on_case = false;
            let (watchers, chosen) = self
                .priority_watchers(ids.project_id, case.priority_id, &values)
                .await?;
            minimums = chosen;
            self.who_can_read(ids, watchers, &[]).await
        } else {
            self.who_can_read(ids, on_case, &[]).await
        };
        let target_facts = TargetFacts {
            target,
            alert,
            due_at,
            target_in_minutes: reading.target_in_minutes,
            now,
        };
        let telling = self
            .start_telling(&facts, readers, None, None, None, |recipient| {
                let audience = TargetAudience {
                    is_on_case,
                    team_name: team
                        .clone()
                        .filter(|_| via_team.contains(&recipient.user_id)),
                    minimum: minimums
                        .get(&recipient.user_id)
                        .map(|minimum| values.notification_choice(minimum)),
                };
                target_alert_message(&facts, &target_facts, &audience, recipient)
            })
            .await;
        let verb = target.verb();
        let is_missed = alert == TargetAlertKind::Missed;
        let time_left = describe_target_duration(minutes_left(due_at, now));
        let headline = if is_missed {
            FeedMarkdown::builder()
                .lit("🚨 **Security case missed its ")
                .text(verb)
                .lit(" target**")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("⏰ **Security case is about to miss its ")
                .text(verb)
                .lit(" target**: ")
                .text(&time_left)
                .lit(" left.")
                .build()
        };
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::ResponseTargets],
            channel_markdown(&headline, &facts),
            if is_missed {
                format!(
                    "Security case {} missed its {verb} target: {}",
                    facts.number, facts.title
                )
            } else {
                format!(
                    "Security case {} is about to miss its {verb} target: {}",
                    facts.number, facts.title
                )
            },
        )
        .await;
        let feed = |count: &str| {
            let what = if is_missed {
                " that this case missed its **"
            } else {
                " that this case is about to miss its **"
            };
            feed_line(&[("🔔 Notified ", count), (what, verb)], "** target.")
        };
        let color = if is_missed { RED_500 } else { YELLOW_500 };
        self.finish_telling(&facts, telling, feed, color).await
    }

    /// The project's members told about cases at `priority_id`: whose chosen priority on their
    /// New Security Case setting it reaches, with that choice; anyone who switched every
    /// channel of it off is left out (`getPriorityWatchers`).
    pub(super) async fn priority_watchers(
        &self,
        project_id: Uuid,
        priority_id: Option<Uuid>,
        values: &CaseValues,
    ) -> Result<(Vec<Recipient>, HashMap<Uuid, StateRow>), String> {
        let members = self.project_members(project_id).await?;
        let settings = self
            .settings(project_id, EVENT_SECURITY_CASE_OPENED, &members)
            .await?;
        let mut people = Vec::new();
        let mut minimums = HashMap::new();
        for member in members {
            let setting = settings.get(&member.user_id);
            if setting.is_some_and(|s| !s.has_channel_on) {
                continue;
            }
            let Some(minimum) =
                values.notification_minimum(setting.and_then(|s| s.minimum_priority_id))
            else {
                continue;
            };
            if values.is_at_least(priority_id, Some(minimum.id)) {
                minimums.insert(member.user_id, minimum);
                people.push(member);
            }
        }
        Ok((people, minimums))
    }

    // ---------- A task handed to somebody ----------

    pub(super) async fn notify_task_assigned(
        &self,
        ids: CaseIds,
        task_id: Uuid,
        user_id: Uuid,
        actor: Option<Uuid>,
    ) -> Result<Vec<Recipient>, String> {
        if actor == Some(user_id) {
            return Ok(Vec::new());
        }
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let task = sqlx::query(
            r#"SELECT "title", "isDone", "assignedToUserId" FROM "SecurityCaseTask"
               WHERE "_id" = $1 AND "projectId" = $2 AND "securityCaseId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(task_id)
        .bind(ids.project_id)
        .bind(ids.case_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The task could not be read: {e}"))?;
        // Told only while it is still theirs and still to do.
        let Some(task) = task else {
            return Ok(Vec::new());
        };
        let is_done: bool = task
            .try_get::<Option<bool>, _>("isDone")
            .ok()
            .flatten()
            .unwrap_or(false);
        let assignee: Option<Uuid> = task.try_get("assignedToUserId").ok().flatten();
        if is_done || assignee != Some(user_id) {
            return Ok(Vec::new());
        }
        let Some(user) = self.user(user_id).await? else {
            return Ok(Vec::new());
        };
        let readers = self.who_can_read(ids, vec![user], &[]).await;
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let assigned_by = match actor {
            Some(actor) => self.actor_name(actor).await?,
            None => None,
        };
        let task_title = task
            .try_get::<Option<String>, _>("title")
            .ok()
            .flatten()
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "A task".to_string());
        // The case's Tasks page: where the email's button and the push open.
        let tasks_url = format!("{}/tasks", facts.url);
        let telling = self
            .start_telling(&facts, readers, Some(&tasks_url), None, None, |_| {
                task_assigned_message(&facts, &task_title, assigned_by.as_deref(), &tasks_url)
            })
            .await;
        let feed = |count: &str| {
            feed_line(
                &[("🔔 Notified ", count), (" of the task **", &task_title)],
                "**.",
            )
        };
        self.finish_telling(&facts, telling, feed, GRAY_500).await
    }

    // ---------- OneUptime AI handed the case to people ----------

    pub(super) async fn notify_ai_handed_off(
        &self,
        ids: CaseIds,
        reason: &str,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let on_case = self.people_on_case(&case).await?;
        let is_on_case = !on_case.is_empty();
        let people_told = if is_on_case {
            on_case
        } else {
            self.priority_watchers(ids.project_id, case.priority_id, &values)
                .await?
                .0
        };
        let readers = self.who_can_read(ids, people_told, &[]).await;
        let telling = self
            .start_telling(&facts, readers, None, None, None, |_| {
                ai_handed_off_message(&facts, reason, is_on_case, &self.ai_name)
            })
            .await;
        let headline = FeedMarkdown::builder()
            .lit("🙋 **")
            .text(&self.ai_name)
            .lit(" handed this case to people.** ")
            .text(reason)
            .build();
        self.post_to_channels(
            &facts,
            vec![WorkspaceUpdateKind::Ai],
            channel_markdown(&headline, &facts),
            format!("{} handed {} to people", self.ai_name, facts.number),
        )
        .await;
        let feed = |count: &str| {
            feed_line(
                &[("🔔 Notified ", count), (" that ", &self.ai_name)],
                " handed this case to people.",
            )
        };
        self.finish_telling(&facts, telling, feed, YELLOW_500).await
    }

    // ---------- A Response Plan step that stopped holding ----------

    pub(super) async fn notify_step_regressed(
        &self,
        ids: CaseIds,
        step_key: &str,
        step_title: &str,
    ) -> Result<Vec<Recipient>, String> {
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let check = sqlx::query(
            r#"SELECT "state", "evidence" FROM "SecurityCaseStepCheck"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "stepKey" = $3
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .bind(step_key)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The step check could not be read: {e}"))?;
        let Some(check) = check else {
            return Ok(Vec::new());
        };
        let state = check
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default();
        if state != "Regressed" {
            return Ok(Vec::new());
        }
        let raw_evidence: Option<Value> = check.try_get("evidence").ok().flatten();
        let Some(sentence) = read_step_check_sentence_from_evidence(raw_evidence.as_ref()) else {
            return Ok(Vec::new());
        };
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let on_case = self.people_on_case(&case).await?;
        let is_on_case = !on_case.is_empty();
        let people_told = if is_on_case {
            on_case
        } else {
            self.priority_watchers(ids.project_id, case.priority_id, &values)
                .await?
                .0
        };
        let readers = self.who_can_read(ids, people_told, &[]).await;
        let telling = self
            .start_telling(&facts, readers, None, None, None, |recipient| {
                let line = word_step_check_sentence(
                    &sentence,
                    recipient.timezone.as_deref(),
                    recipient.clock_format.as_deref(),
                );
                step_regressed_message(&facts, &line, step_title, is_on_case)
            })
            .await;
        let feed = |count: &str| {
            feed_line(
                &[("🔔 Notified ", count)],
                " that a step of this case stopped holding.",
            )
        };
        self.finish_telling(&facts, telling, feed, RED_500).await
    }

    // ---------- A playbook's step that waits for approval ----------

    /// Asks the people on the case who may approve a playbook's step to - or, when nobody on it
    /// may, every member who may - but never the person whose run it is, who is looking at it;
    /// then posts the approval, with its buttons, to the channels of the project's Security Case
    /// rules that want approvals (`notifyApprovalRequested`). Nothing once somebody decided or the
    /// run was cancelled.
    pub(super) async fn notify_approval_requested(
        &self,
        ids: CaseIds,
        run_id: Uuid,
    ) -> Result<Vec<Recipient>, String> {
        let run = sqlx::query(
            r#"SELECT "status", "playbookName", "trigger", "triggeredByUserId", "steps",
                      "stepResults", "currentStepIndex"::bigint AS "stepIndex"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(ids.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The playbook run could not be read: {e}"))?;
        let text = |column: &str| {
            run.as_ref()
                .and_then(|run| run.try_get::<Option<String>, _>(column).ok().flatten())
                .filter(|text| !text.is_empty())
        };
        if text("status").as_deref() != Some("Waiting for Approval") {
            return Ok(Vec::new());
        }
        let Some(run) = run.as_ref() else {
            return Ok(Vec::new());
        };
        let Some(case) = self.read_case(ids).await? else {
            return Ok(Vec::new());
        };
        if case.is_setup_test() {
            return Ok(Vec::new());
        }
        let values = CaseValues::read(self.pool(), ids.project_id).await?;
        let facts = self.facts(&case, &values).await?;
        let steps: Option<Value> = run.try_get("steps").ok().flatten();
        let index = run
            .try_get::<Option<i64>, _>("stepIndex")
            .ok()
            .flatten()
            .and_then(|index| usize::try_from(index).ok())
            .unwrap_or(0);
        let started_by: Option<Uuid> = run.try_get("triggeredByUserId").ok().flatten();
        // For a step that acts on users, hosts or addresses: the ones it would act on.
        let results: Option<Value> = run.try_get("stepResults").ok().flatten();
        let targets: Vec<String> = results
            .as_ref()
            .and_then(|results| results.get(index)?.get("targets")?.as_array())
            .into_iter()
            .flatten()
            .filter(|target| target.get("state").and_then(Value::as_str) == Some("Proposed"))
            .filter_map(|target| target.get("value")?.as_str().map(str::to_string))
            .collect();
        let description = describe_step(steps.as_ref(), index);
        let title = parse_steps(steps.as_ref(), playbook_action)
            .ok()
            .and_then(|steps| steps.get(index).map(|step| step.action.title.to_string()))
            .unwrap_or_default();
        let waiting = WaitingStep {
            description,
            title,
            playbook: text("playbookName").unwrap_or_else(|| "Playbook".to_string()),
            started_by: match started_by {
                Some(user_id) => self
                    .actor_name(user_id)
                    .await?
                    .unwrap_or_else(|| "By hand".to_string()),
                None => describe_run_trigger(&text("trigger").unwrap_or_default()).to_string(),
            },
            targets,
            approval_url: format!("{}/playbook-runs", facts.url),
        };
        // Who may decide: whoever can read the case and move its runs along.
        let approvers = table("SecurityPlaybookRun")
            .map_err(|error| error.to_string())?
            .update_permissions();
        let not_starter = |people: Vec<Recipient>| -> Vec<Recipient> {
            people
                .into_iter()
                .filter(|person| Some(person.user_id) != started_by)
                .collect()
        };
        let on_case = not_starter(self.people_on_case(&case).await?);
        let mut readers = self.who_can_read(ids, on_case, approvers).await;
        let is_on_case = !readers.people.is_empty();
        if !is_on_case {
            if readers.unknown > 0 {
                return Err(format!(
                    "{} on the case may be able to approve the step: the database did not say",
                    people(readers.unknown)
                ));
            }
            let members = not_starter(self.project_members(ids.project_id).await?);
            readers = self.who_can_read(ids, members, approvers).await;
        }
        let approval = PlaybookApproval {
            project_id: ids.project_id.to_string(),
            run_id: run_id.to_string(),
            step_index: u32::try_from(index).unwrap_or(0),
        };
        // The direct message is written once in each language they read.
        let languages: Vec<&str> = readers
            .people
            .iter()
            .map(|person| to_reader_language(person.language.as_deref()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let rendered = self
            .deps
            .workspace_messaging
            .render_playbook_approval(&approval, &languages)
            .await;
        let email_evidence = match rendered.as_ref() {
            Some(r) => Some(r.email.clone()),
            None => {
                self.read_fallback_approval_email_evidence(
                    ids,
                    steps.as_ref(),
                    results.as_ref(),
                    index,
                    &waiting.approval_url,
                )
                .await?
            }
        };
        let approval_url = email_evidence
            .as_ref()
            .map(|e| e.approval_url.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&waiting.approval_url);
        let dms = rendered.as_ref().map(|r| r.direct_messages.as_slice());
        let telling = self
            .start_telling(
                &facts,
                readers,
                Some(approval_url),
                Some(run_id),
                dms,
                |_| {
                    approval_requested_message(
                        &facts,
                        &waiting,
                        email_evidence.as_ref(),
                        is_on_case,
                        &self.product,
                    )
                },
            )
            .await;
        if !self.notice.is_in_channels() {
            // The approval with its buttons, kept so every copy says later who decided.
            self.deps
                .workspace_messaging
                .post_playbook_approval(&approval)
                .await;
            self.notice.note_in_channels(self.pool()).await;
        }
        let feed = |count: &str| {
            feed_line(
                &[
                    ("🔔 Asked ", count),
                    (" to approve ", &waiting.description),
                    (" of playbook **", &waiting.playbook),
                ],
                "**.",
            )
        };
        let told = self.finish_telling(&facts, telling, feed, YELLOW_500).await;
        if dms.is_some() && !told.as_ref().is_ok_and(Vec::is_empty) {
            // Decided while DMs were in flight: refresh kept copies now (`keepDirectMessage`).
            self.deps
                .workspace_messaging
                .refresh_playbook_approvals(&ids.project_id.to_string(), &run_id.to_string())
                .await;
        }
        told
    }

    /// Reads approval email evidence directly from PostgreSQL when `WorkspaceMessaging` did not
    /// supply a pre-rendered approval (e.g. a server or test without a workspace engine).
    pub(super) async fn read_fallback_approval_email_evidence(
        &self,
        ids: CaseIds,
        steps: Option<&Value>,
        results: Option<&Value>,
        index: usize,
        approval_url: &str,
    ) -> Result<Option<PlaybookApprovalEmailEvidence>, String> {
        let unread = |e: sqlx::Error| format!("What the step acts on could not be read: {e}");
        let step_val = steps.and_then(|steps| steps.as_array()?.get(index));
        let Some((step_val, action)) =
            step_val.and_then(|step| Some((step, step.get("action")?.as_str()?)))
        else {
            return Ok(None);
        };
        let connection_id = step_val
            .get("config")
            .and_then(|c| c.get("connectionId"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::try_parse(s).ok());
        let connection_name = match connection_id {
            Some(cid) => sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "name" FROM "SecurityEventConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .bind(ids.project_id)
            .fetch_optional(self.pool())
            .await
            .map_err(unread)?
            .flatten()
            .filter(|n| !n.trim().is_empty()),
            None => None,
        };
        let raw_targets = results
            .and_then(|r| r.as_array()?.get(index)?.get("targets")?.as_array())
            .cloned()
            .unwrap_or_default();
        let words = ApprovalWords::in_english().with_days();
        let mut targets = Vec::new();
        let mut left_alone = Vec::new();
        for raw_target in &raw_targets {
            let value = raw_target
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if value.is_empty() {
                continue;
            }
            let state = raw_target
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let is_protected = state == "Protected";
            let view = ApprovalTargetView {
                value,
                reason: raw_target
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                state,
                detail: raw_target
                    .get("detail")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                protected_by: raw_target
                    .get("protectedBy")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                undone_by_name: None,
                undone_at: None,
            };
            let plain = words.target(&view).text;
            if is_protected {
                left_alone.push(plain);
            } else {
                targets.push(plain);
            }
        }
        let mut evidence_items = Vec::new();
        let det_rows = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "matchedEvents" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               LIMIT 100"#,
        )
        .bind(ids.project_id)
        .bind(ids.case_id)
        .fetch_all(self.pool())
        .await
        .map_err(unread)?;
        let (mut rejected, mut reached_app, mut errored, mut reached_database) =
            (0_u64, 0_u64, 0_u64, 0_u64);
        for matched in det_rows.into_iter().flatten() {
            if let Some(outcomes) = matched.get("outcomes").and_then(Value::as_object) {
                let count_of = |key: &str| {
                    outcomes
                        .get(key)
                        .and_then(|v| {
                            v.as_u64().or_else(|| {
                                v.as_i64().map(|n| u64::try_from(n.max(0)).unwrap_or(0))
                            })
                        })
                        .unwrap_or(0)
                };
                rejected += count_of(SecurityEventRequestOutcome::Rejected.as_str());
                reached_app += count_of(SecurityEventRequestOutcome::ReachedApp.as_str());
                errored += count_of(SecurityEventRequestOutcome::Errored.as_str());
                reached_database += count_of(SecurityEventRequestOutcome::ReachedDatabase.as_str());
            }
        }
        if rejected + reached_app + errored + reached_database > 0 {
            evidence_items.push(ApprovalEvidence::Requests {
                rejected,
                reached_app,
                errored,
                reached_database,
            });
        }
        let acts_on = acts_on_entities(action);
        let acts_on_some = raw_targets
            .iter()
            .any(|t| t.get("state").and_then(Value::as_str) != Some("Protected"));
        if acts_on && acts_on_some {
            evidence_items.push(ApprovalEvidence::NotProtected);
        }
        let undo_action = acts_on.then(|| undo_action_of(action)).flatten();
        Ok(Some(PlaybookApprovalEmailEvidence {
            action: words.action(action, connection_name.as_deref()).text,
            targets,
            left_alone,
            evidence: words
                .evidence(&evidence_items)
                .into_iter()
                .map(|line| line.text)
                .collect(),
            undo: words.undo(undo_action).text,
            approval_url: approval_url.to_owned(),
        }))
    }
}
