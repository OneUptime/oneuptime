//! Recipient lookup, case facts loading, channel posting, and feed recording.

use super::messages::WhyTold;
use super::*;
use crate::security_case_ai_hold_words::{AiHoldAction, AiHoldBlock};
use crate::security_case_targets::TargetMoments;
use crate::security_case_values::{CaseValues, StateRow};
use crate::security_data_hooks::common::{holds_any_of, table};
use crate::security_data_hooks::security_case_feed::{
    write_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_signals::entities::{merge_security_entities, SecurityEntity};
use chrono::{DateTime, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::workspace_messaging::{
    PlaybookApprovalDirectMessage, WorkspaceEventType, WorkspaceMessage, WorkspaceRecord,
    WorkspaceUpdateKind,
};
use ou_db_pg::DbError;
use ou_i18n::to_reader_language;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_model_hooks::feed::{member_name, team_name, user_text, FEED_NOBODY_NAMED, GRAY_500};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::executors::owner_notifications::{
    owners_told, start_telling_owner_with, OwnerDeliveryOutcome, Settled,
};
use ou_workers::owner_words::{PUSH_DATA_VAR, PUSH_REQUIRE_INTERACTION_VAR, PUSH_TAG_VAR};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationDeliveryOptions, WorkspaceDirectMessageBlocks,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The people a notice is for who can read its case.
#[derive(Debug, Default)]
pub(super) struct Readers {
    pub(super) people: Vec<Recipient>,
    /// How many others there are of whom the database did not say whether they can.
    pub(super) unknown: usize,
}

/// Who hears what the people on a case are to know, and why it is they who do.
#[derive(Debug)]
pub(super) struct Audience {
    pub(super) readers: Readers,
    pub(super) why: WhyTold,
    /// From which priority on somebody who is not on the case is told about cases.
    pub(super) minimums: HashMap<Uuid, StateRow>,
}

/// The people a notice is for, being told ([`Notifier::start_telling`]).
#[derive(Debug, Default)]
pub(super) struct Telling {
    started: Vec<Result<Result<Settled, OwnerDeliveryOutcome>, sqlx::Error>>,
    /// How many are to be asked about again.
    unknown: usize,
}

impl Telling {
    /// Both of them, as one.
    pub(super) fn and(mut self, others: Self) -> Self {
        self.started.extend(others.started);
        self.unknown += others.unknown;
        self
    }
}

impl<'a> Notifier<'a> {
    // ---------- Who ----------

    /// The people on the case: its team's members, and its assignee (`getPeopleOnCase`).
    pub(super) async fn people_on_case(&self, case: &CaseRow) -> Result<Vec<Recipient>, String> {
        let mut on_case = Vec::new();
        if let Some(team_id) = case.assigned_to_team_id {
            on_case.extend(self.team_members(case.project_id, team_id).await?);
        }
        if let Some(user_id) = case.assigned_to_user_id {
            if let Some(assignee) = self.user(user_id).await? {
                on_case.push(assignee);
            }
        }
        Ok(on_case)
    }

    /// Who hears what the people on the case are to know: those of them who can read it, and
    /// when there is nobody who can, the people told about cases at its priority. While the
    /// database does not say whether somebody on it can, it goes to nobody in their place: the
    /// next try asks again.
    pub(super) async fn audience_of(
        &self,
        case: &CaseRow,
        values: &CaseValues,
    ) -> Result<Audience, String> {
        let ids = CaseIds {
            project_id: case.project_id,
            case_id: case.id,
        };
        let on_case = self.people_on_case(case).await?;
        let readers = self.who_can_read(ids, on_case, &[]).await;
        if !readers.people.is_empty() || readers.unknown > 0 {
            return Ok(Audience {
                readers,
                why: WhyTold::OnCase,
                minimums: HashMap::new(),
            });
        }
        let (watchers, minimums) = self
            .priority_watchers(case.project_id, case.priority_id, values)
            .await?;
        let is_assigned = case.assigned_to_user_id.is_some() || case.assigned_to_team_id.is_some();
        Ok(Audience {
            readers: self.who_can_read(ids, watchers, &[]).await,
            why: if is_assigned {
                WhyTold::NobodyOnCaseSeesIt
            } else {
                WhyTold::NobodyOnCase
            },
            minimums,
        })
    }

    /// The people among `people` who can read the case - and hold one of `also_holding`, when
    /// given - by the check their own read goes through; anyone who has left the project reads
    /// nothing (`whoCanRead`). One of whom the database does not say is asked about again by the
    /// next try.
    pub(super) async fn who_can_read(
        &self,
        ids: CaseIds,
        people: Vec<Recipient>,
        also_holding: &[&str],
    ) -> Readers {
        let mut readers = Readers::default();
        for person in unique_people(people) {
            match self.can_read_case(ids, person.user_id, also_holding).await {
                Ok(true) => readers.people.push(person),
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(
                        user_id = %person.user_id, case_id = %ids.case_id, error = %error,
                        "SecurityCaseNotifications: could not tell whether a user can read a case"
                    );
                    readers.unknown += 1;
                }
            }
        }
        readers
    }

    /// Whether `user_id` can read the case: a member of its project, holding a role that reads
    /// cases (and one of `also_holding`), whose own read of it finds it (`canReadCase`).
    ///
    /// # Errors
    ///
    /// When the database does not say.
    pub(super) async fn can_read_case(
        &self,
        ids: CaseIds,
        user_id: Uuid,
        also_holding: &[&str],
    ) -> Result<bool, DbError> {
        let project = ids.project_id.to_string();
        let person = user_id.to_string();
        let props = match props_of_person_in_project(self.pool(), &person, &project).await {
            Ok(props) => props,
            Err(error) if error.is_refusal() => return Ok(false),
            Err(error) => return Err(error),
        };
        if !is_project_member(&props, &project) {
            return Ok(false);
        }
        let case_table = table("SecurityCase")?;
        if !holds_any_of(&props, &project, case_table.read_permissions()) {
            return Ok(false);
        }
        if !also_holding.is_empty() && !holds_any_of(&props, &project, also_holding) {
            return Ok(false);
        }
        let mut query = Map::new();
        query.insert("_id".into(), json!(ids.case_id.to_string()));
        query.insert("projectId".into(), json!(project));
        let mut select = Map::new();
        select.insert("_id".into(), Value::Bool(true));
        match self
            .deps
            .service
            .find_by(case_table, query, Some(&select), None, 0, 1, &props, false)
            .await
        {
            Ok(found) => Ok(!found.rows.is_empty()),
            Err(error) if error.is_refusal() => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Every member of the project who has accepted their invitation, once each
    /// (`getProjectMembers`).
    pub(super) async fn project_members(&self, project_id: Uuid) -> Result<Vec<Recipient>, String> {
        let rows = sqlx::query(
            r#"SELECT tm."userId", u."name", u."email", u."timezone", u."clockFormat", u."language"
               FROM "TeamMember" tm
               LEFT JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL AND tm."userId" IS NOT NULL
               ORDER BY tm."createdAt" ASC, tm."_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(self.pool())
        .await
        .map_err(|e| format!("The project's members could not be read: {e}"))?;
        Ok(unique_people(
            rows.iter().filter_map(recipient_of).collect(),
        ))
    }

    /// A team's members who have accepted their invitation, once each (`getTeamMembers`).
    pub(super) async fn team_members(
        &self,
        project_id: Uuid,
        team_id: Uuid,
    ) -> Result<Vec<Recipient>, String> {
        let rows = sqlx::query(
            r#"SELECT tm."userId", u."name", u."email", u."timezone", u."clockFormat", u."language"
               FROM "TeamMember" tm
               LEFT JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."teamId" = $2 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL AND tm."userId" IS NOT NULL
               ORDER BY tm."createdAt" ASC, tm."_id" ASC"#,
        )
        .bind(project_id)
        .bind(team_id)
        .fetch_all(self.pool())
        .await
        .map_err(|e| format!("The team's members could not be read: {e}"))?;
        Ok(unique_people(
            rows.iter().filter_map(recipient_of).collect(),
        ))
    }

    /// A user, none for somebody who is gone (`getUser`).
    pub(super) async fn user(&self, user_id: Uuid) -> Result<Option<Recipient>, String> {
        let row = sqlx::query(
            r#"SELECT "_id" AS "userId", "name", "email", "timezone", "clockFormat", "language"
               FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The user could not be read: {e}"))?;
        Ok(row.as_ref().and_then(recipient_of))
    }

    /// Who did something to a case, as a message names them: by their name, else the part of
    /// their address before the "@"; never their address; none for somebody who is gone
    /// (`getActorName`).
    pub(super) async fn actor_name(&self, user_id: Uuid) -> Result<Option<String>, String> {
        Ok(self.user(user_id).await?.and_then(|actor| {
            Some(member_name(actor.name.as_deref(), actor.email.as_deref()))
                .filter(|n| !n.is_empty())
        }))
    }

    /// A team's name, "a team" for one that is gone (`getTeamName`).
    pub(super) async fn team_name(&self, team_id: Uuid) -> Result<String, String> {
        Ok(team_name(&self.deps.service, &team_id.to_string())
            .await
            .map_err(|e| format!("The team could not be read: {e}"))?
            .unwrap_or_else(|| "a team".to_string()))
    }

    /// The people's settings for one event, by user (`getSettings`).
    pub(super) async fn settings(
        &self,
        project_id: Uuid,
        event_type: &str,
        people: &[Recipient],
    ) -> Result<HashMap<Uuid, Setting>, String> {
        if people.is_empty() {
            return Ok(HashMap::new());
        }
        let user_ids: Vec<Uuid> = people.iter().map(|p| p.user_id).collect();
        let rows = sqlx::query(
            r#"SELECT "userId", "minimumSecurityCasePriorityId", "alertByEmail", "alertBySMS",
                      "alertByCall", "alertByPush", "alertByTelegram", "alertBySlack",
                      "alertByMicrosoftTeams", "alertByMattermost", "alertByWebhook",
                      "alertByCustomChannel"
               FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "eventType" = $2 AND "userId" = ANY($3)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .bind(event_type)
        .bind(&user_ids)
        .fetch_all(self.pool())
        .await
        .map_err(|e| format!("The notification settings could not be read: {e}"))?;
        let mut settings = HashMap::new();
        for row in rows {
            let Ok(Some(user_id)) = row.try_get::<Option<Uuid>, _>("userId") else {
                continue;
            };
            let on = |column: &str| {
                row.try_get::<Option<bool>, _>(column)
                    .ok()
                    .flatten()
                    .unwrap_or(false)
            };
            // WhatsApp switched on for an event it has no approved template for - every
            // security case event - sends nothing, so it is not a channel that can tell them.
            let has_channel_on = [
                "alertByEmail",
                "alertBySMS",
                "alertByCall",
                "alertByPush",
                "alertByTelegram",
                "alertBySlack",
                "alertByMicrosoftTeams",
                "alertByMattermost",
                "alertByWebhook",
                "alertByCustomChannel",
            ]
            .iter()
            .any(|column| on(column));
            settings.insert(
                user_id,
                Setting {
                    minimum_priority_id: row
                        .try_get("minimumSecurityCasePriorityId")
                        .ok()
                        .flatten(),
                    has_channel_on,
                },
            );
        }
        Ok(settings)
    }

    // ---------- What ----------

    pub(super) async fn read_case(&self, ids: CaseIds) -> Result<Option<CaseRow>, String> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "caseNumberWithPrefix", "title", "description",
                      "securityCasePriorityId", "notifiedSecurityCasePriorityId",
                      "securityCaseStatusId", "source", "entities", "mitreTactics",
                      "detectionCount"::bigint AS "detectionCount", "assignedToUserId",
                      "assignedToTeamId", "groupingKey", "createdAt", "acknowledgedAt",
                      "containedAt", "closedAt", "acknowledgeDueAt", "containDueAt",
                      "acknowledgeMissedAt", "containMissedAt", "aiHoldOutcome",
                      "aiHoldEndedAt", "aiHoldEndedByUserId", "aiHandOffReason",
                      "aiVerdict", "aiTookCaseAt"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(ids.case_id)
        .bind(ids.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The case could not be read: {e}"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let at = |column: &str| {
            row.try_get::<Option<DateTime<Utc>>, _>(column)
                .ok()
                .flatten()
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
        Ok(Some(CaseRow {
            id: ids.case_id,
            project_id: ids.project_id,
            number: text("caseNumberWithPrefix"),
            title: text("title"),
            description: text("description"),
            priority_id: id("securityCasePriorityId"),
            notified_priority_id: id("notifiedSecurityCasePriorityId"),
            status_id: id("securityCaseStatusId"),
            source: text("source"),
            entities: row.try_get::<Option<Value>, _>("entities").ok().flatten(),
            mitre_tactics: row
                .try_get::<Option<Value>, _>("mitreTactics")
                .ok()
                .flatten(),
            detection_count: row
                .try_get::<Option<i64>, _>("detectionCount")
                .ok()
                .flatten(),
            assigned_to_user_id: id("assignedToUserId"),
            assigned_to_team_id: id("assignedToTeamId"),
            grouping_key: text("groupingKey"),
            created_at: at("createdAt"),
            moments: TargetMoments {
                created_at: at("createdAt"),
                acknowledged_at: at("acknowledgedAt"),
                contained_at: at("containedAt"),
                closed_at: at("closedAt"),
                acknowledge_due_at: at("acknowledgeDueAt"),
                contain_due_at: at("containDueAt"),
                acknowledge_missed_at: at("acknowledgeMissedAt"),
                contain_missed_at: at("containMissedAt"),
                ..TargetMoments::default()
            },
            ai_hold_outcome: text("aiHoldOutcome"),
            ai_hold_ended_at: at("aiHoldEndedAt"),
            ai_hold_ended_by_user_id: id("aiHoldEndedByUserId"),
            ai_hand_off_reason: text("aiHandOffReason"),
            ai_verdict: text("aiVerdict"),
            ai_took_case_at: at("aiTookCaseAt"),
        }))
    }

    /// What every message about the case says about it, its priority and status as the project
    /// names them now (`getFacts`).
    pub(super) async fn facts(&self, case: &CaseRow, values: &CaseValues) -> Result<Facts, String> {
        let priority = values.priority(case.priority_id);
        let status = values.status(case.status_id);
        let project_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(case.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|e| format!("The project could not be read: {e}"))?
        .flatten();
        let mut assignee = "Unassigned".to_string();
        if let Some(user_id) = case.assigned_to_user_id {
            let name = user_text(
                &self.deps.service,
                &user_id.to_string(),
                Some(&case.project_id.to_string()),
            )
            .await
            .map_err(|e| format!("The assignee could not be read: {e}"))?;
            if !name.is_empty() {
                assignee = name;
            }
        } else if let Some(team_id) = case.assigned_to_team_id {
            assignee = self.team_name(team_id).await?;
        }
        let description_html = case
            .description
            .as_deref()
            .filter(|description| !description.trim().is_empty())
            .map(ou_markdown::render_email_markdown)
            .unwrap_or_default();
        let entities = merge_security_entities(&[&stored_entities(case.entities.as_ref())]);
        let mitre_tactics = match &case.mitre_tactics {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        Ok(Facts {
            case_id: case.id,
            project_id: case.project_id,
            number: case
                .number
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Case".to_string()),
            title: case
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Untitled case".to_string()),
            priority: priority.map(|p| p.name.clone()).unwrap_or_default(),
            priority_color: priority
                .and_then(|p| p.color.clone())
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| GRAY_500.to_string()),
            is_critical: values.is_critical(case.priority_id),
            status: status.map(|s| s.name.clone()).unwrap_or_default(),
            source: case.source.clone().unwrap_or_default(),
            assignee,
            entities,
            mitre_tactics,
            detection_count: case.detection_count.unwrap_or(0),
            project_name: project_name.unwrap_or_default(),
            url: self.dashboard.add_route(&format!(
                "/{}/security-events/cases/{}",
                case.project_id, case.id
            )),
            description_html,
        })
    }

    // ---------- Sending ----------

    /// Starts to tell each of `readers` as they chose to hear; one person's failure is nobody
    /// else's, and whoever an earlier try told is not told again (`sendToPeople`). `url` is where
    /// the push opens, when not the case's Overview. `workspace_dms` are the direct message in
    /// each language the people read: each gets theirs. [`Self::finish_telling`] hears how it
    /// went.
    pub(super) async fn start_telling<F>(
        &self,
        facts: &Facts,
        readers: Readers,
        url: Option<&str>,
        run_id: Option<Uuid>,
        workspace_dms: Option<&[PlaybookApprovalDirectMessage]>,
        message: F,
    ) -> Telling
    where
        F: Fn(&Recipient) -> Message,
    {
        let mut telling = Telling {
            unknown: readers.unknown,
            ..Telling::default()
        };
        let push_url = url.unwrap_or(&facts.url);
        let push_tag = format!("security-case-{}", facts.case_id);
        for recipient in &readers.people {
            let message = message(recipient);
            // A member who joined before these events existed gets them now.
            let settings =
                ensure_security_case_settings(self.pool(), facts.project_id, recipient.user_id);
            if let Err(error) = settings.await {
                telling.started.push(Err(error));
                continue;
            }
            let mut vars = message.email_vars;
            // The push opens the case (or its Tasks / Approval screen) in the app
            // (`createSecurityCaseNotification`), replaces earlier pushes for the case via `tag`,
            // and stays on screen for critical cases (`requireInteraction`).
            vars.insert("pushEntityType".into(), json!("security-case"));
            vars.insert("pushEntityId".into(), json!(facts.case_id.to_string()));
            let mut push_data = Map::new();
            push_data.insert("type".into(), json!(message.push_type));
            push_data.insert("entityType".into(), json!("security-case"));
            push_data.insert("entityId".into(), json!(facts.case_id.to_string()));
            push_data.insert("projectId".into(), json!(facts.project_id.to_string()));
            push_data.insert("url".into(), json!(push_url));
            if let Some(rid) = run_id {
                push_data.insert("runId".into(), json!(rid.to_string()));
            }
            vars.insert(PUSH_DATA_VAR.into(), Value::Object(push_data));
            vars.insert(PUSH_TAG_VAR.into(), json!(push_tag));
            vars.insert(
                PUSH_REQUIRE_INTERACTION_VAR.into(),
                json!(message.require_interaction),
            );
            let request = SendUserNotificationRequest {
                project_id: facts.project_id,
                user_id: recipient.user_id,
                event_type: message.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: message.subject,
                    is_subject_literal: true,
                    template_type: Some(message.template.to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: message.sms,
                call_message: message.call,
                push_title: message.push_title,
                push_body: message.push_body,
                push_url: Some(push_url.to_string()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(facts.project_id),
                    user_id: Some(recipient.user_id),
                    security_case_id: Some(facts.case_id),
                    ..NotificationAbout::default()
                },
            };
            let workspace_dm = workspace_dms.and_then(|dms| {
                let language = to_reader_language(recipient.language.as_deref());
                dms.iter().find(|dm| dm.language == language)
            });
            let options = UserNotificationDeliveryOptions {
                at_once: message.force_immediate,
                attachments: Vec::new(),
                workspace_dm_blocks: workspace_dm.map(|dm| WorkspaceDirectMessageBlocks {
                    slack_blocks: dm.slack_blocks.clone(),
                    teams_card: dm.teams_card.clone(),
                    mattermost: None,
                    notification_text: dm.notification_text.clone(),
                    live_message_key: Some(dm.message_key.clone()),
                    content_hash: Some(dm.content_hash.clone()),
                    language: Some(dm.language.clone()),
                }),
            };
            let row = self.notice.row_of(facts.ids(), recipient.user_id);
            let started =
                start_telling_owner_with(self.pool(), &self.notifications, &row, &request, options);
            telling.started.push(Ok(started.await));
        }
        telling
    }

    /// Waits until each of them is told or cannot be, and has the case's feed say who was, with
    /// the line that `feed` makes of how many they are.
    ///
    /// # Errors
    ///
    /// Somebody is still to be told, or the feed does not say yet who was. The next try goes on
    /// with that.
    pub(super) async fn finish_telling(
        &self,
        facts: &Facts,
        telling: Telling,
        feed: impl Fn(&str) -> String,
        display_color: &'static str,
    ) -> Result<Vec<Recipient>, String> {
        let (_, not_told) = owners_told(telling.started).await;
        let news = self
            .told_since(facts)
            .await
            .map_err(|error| format!("Who was told about the case could not be read: {error}"))?;
        let (rows, told): (Vec<Uuid>, Vec<Recipient>) = news.into_iter().unzip();
        if !told.is_empty() {
            self.record_in_feed(facts, &told, &feed(&people(told.len())), display_color)
                .await
                .map_err(|error| format!("The case's feed could not say who was told: {error}"))?;
            self.note_in_feed(facts, &rows).await;
        }
        let left = telling.unknown + not_told.len();
        if left > 0 {
            let why = not_told.first().map_or(
                "the database did not say whether they can read the case",
                String::as_str,
            );
            return Err(format!(
                "{} still to be told of the case: {why}",
                people(left)
            ));
        }
        Ok(told)
    }

    /// Those this notice told of whom the case's feed does not say so yet, with the row of each,
    /// in the order they were told.
    async fn told_since(&self, facts: &Facts) -> Result<Vec<(Uuid, Recipient)>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT told."_id", told."userId", u."name", u."email", u."timezone",
                      u."clockFormat", u."language"
               FROM "OwnerNotificationDelivery" told
               LEFT JOIN "User" u ON u."_id" = told."userId" AND u."deletedAt" IS NULL
               WHERE told."projectId" = $1 AND told."kind" = $2 AND told."resourceId" = $3
                 AND told."eventId" = $4 AND told."status" = 'Sent'
                 AND told."feedStatus" = 'Pending' AND told."deletedAt" IS NULL
               ORDER BY told."createdAt" ASC, told."_id" ASC"#,
        )
        .bind(facts.project_id)
        .bind(self.notice.delivery_kind())
        .bind(facts.case_id)
        .bind(self.notice.id())
        .fetch_all(self.pool())
        .await?;
        let mut told = Vec::new();
        for row in &rows {
            if let Some(person) = recipient_of(row) {
                told.push((row.try_get("_id")?, person));
            }
        }
        Ok(told)
    }

    /// Notes that the case's feed says of the people of `rows` that they were told.
    async fn note_in_feed(&self, facts: &Facts, rows: &[Uuid]) {
        let noted = sqlx::query(
            r#"UPDATE "OwnerNotificationDelivery"
               SET "feedStatus" = 'Written', "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = ANY($1)"#,
        )
        .bind(rows)
        .execute(self.pool())
        .await;
        if let Err(error) = noted {
            tracing::error!(
                case_id = %facts.case_id, %error,
                "SecurityCaseNotifications: could not note that a case's feed says who was told"
            );
        }
    }

    /// The case's feed says who was told, one name each - a member by their name, else the
    /// part of their address before the "@", never their address (`recordInFeed`).
    async fn record_in_feed(
        &self,
        facts: &Facts,
        notified: &[Recipient],
        feed_info: &str,
        display_color: &'static str,
    ) -> Result<(), DbError> {
        let names: Vec<String> = notified
            .iter()
            .map(|person| {
                Some(member_name(person.name.as_deref(), person.email.as_deref()))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string())
            })
            .collect();
        let items: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::from).collect();
        let more = FeedMarkdown::bullet_list(&items, None).into_string();
        let (project, case) = (facts.project_id.to_string(), facts.case_id.to_string());
        write_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &project,
                security_case_id: &case,
                feed_info_in_markdown: feed_info,
                event_type: EVENT_NOTIFICATION,
                more_information_in_markdown: Some(&more),
                display_color: Some(display_color),
                user_id: None,
                posted_at: None,
            },
        )
        .await
    }

    /// The channels and chats of the project's Security Case rules that match the case and post
    /// this notice (`postToChannels`), unless an earlier try posted it. Never fails: each channel
    /// has tries of its own.
    pub(super) async fn post_to_channels(
        &self,
        facts: &Facts,
        update_kinds: Vec<WorkspaceUpdateKind>,
        markdown: String,
        notification_text: String,
    ) {
        if self.notice.is_in_channels() {
            return;
        }
        let mut message = WorkspaceMessage::new(
            WorkspaceRecord::new(
                facts.project_id.to_string(),
                WorkspaceEventType::SecurityCase,
                facts.case_id.to_string(),
            ),
            markdown,
        );
        message.notification_text = Some(notification_text);
        message.update_kinds = Some(update_kinds);
        self.deps.workspace_messaging.post_message(&message).await;
        self.notice.note_in_channels(self.pool()).await;
    }
}

/// What was done on a held case (`SecurityCaseAiHoldWork`).

#[derive(Debug, Default)]
pub(super) struct AiHoldWork {
    pub(super) actions: Vec<AiHoldAction>,
    pub(super) blocks: Vec<AiHoldBlock>,
    pub(super) destinations: Vec<String>,
    pub(super) is_nothing_through: bool,
}

/// A person of a `userId, name, email, timezone, clockFormat, language` row (`toRecipient`).
pub(super) fn recipient_of(row: &sqlx::postgres::PgRow) -> Option<Recipient> {
    let text = |column: &str| {
        row.try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .filter(|value| !value.is_empty())
    };
    Some(Recipient {
        user_id: row.try_get::<Option<Uuid>, _>("userId").ok().flatten()?,
        name: text("name"),
        email: text("email"),
        timezone: text("timezone"),
        clock_format: text("clockFormat"),
        language: text("language"),
    })
}

/// Each person once, the first time they come (`uniquePeople`).
pub(super) fn unique_people(people: Vec<Recipient>) -> Vec<Recipient> {
    let mut seen = HashSet::new();
    people
        .into_iter()
        .filter(|person| seen.insert(person.user_id))
        .collect()
}

/// A case's `entities` column as stored, each as written, for the merge to type and dedupe.
pub(super) fn stored_entities(value: Option<&Value>) -> Vec<SecurityEntity> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let value = item.get("value")?.as_str()?;
            let entity_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
            Some(SecurityEntity::new(entity_type, value))
        })
        .collect()
}

/// Gives the person every security case setting they do not have yet, email and push on
/// (`addSecurityCaseNotificationSettings`).
pub(super) async fn ensure_security_case_settings(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    for event_type in SECURITY_CASE_EVENTS {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
                   "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
                   "alertByMattermost", "alertByCustomChannel", "createdByActorType"
               )
               SELECT $1, NOW(), NOW(), 1, $2, $3, $4::text,
                      TRUE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE,
                      'System'
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting"
                   WHERE "projectId" = $2 AND "userId" = $3 AND "eventType" = $4
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(event_type)
        .execute(pool)
        .await?;
    }
    Ok(())
}
