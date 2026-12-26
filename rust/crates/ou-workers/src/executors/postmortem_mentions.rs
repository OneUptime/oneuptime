//! Tells people that somebody mentioned them in an incident's postmortem, or in a comment on it
//! (Node's `PostmortemMentionNotifications`): those who are in the project and may read the
//! incident themselves, never the one who wrote the mention.
//!
//! They are owed it from the moment it is noted that they were told: whoever nothing reached is
//! told by a later run.

use crate::catalog::JobDomain;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::incidents::parse_uuid_array_json;
use crate::executors::support::{failed, may_read, ExecutorDeps};
use crate::owed_notices::{Notice, Telling};
use crate::owner_words::{call, sms, OwnerPush};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_POSTMORTEM_MENTION,
};
use async_trait::async_trait;
use ou_config::escape::escape_html;
use ou_config::js;
use ou_db_pg::owed_notices::change_owing;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_notifications::email_templates::EmailEnvelope;
use ou_realtime::postmortem::{PostmortemMentionDispatch, POSTMORTEM_MENTION_NOTICE_JOB_NAME};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// How many comments a run takes; the rest are taken the next minute.
const COMMENTS_PER_RUN: i64 = 200;
/// The longest excerpt a message carries (`MENTION_EXCERPT_MAX_LENGTH`).
const LONGEST_EXCERPT: usize = 280;

/// Where people were mentioned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Comment,
    Postmortem,
}

/// People whom one person mentioned in one place.
#[derive(Debug, Clone)]
pub(super) struct Mentions {
    pub(super) project_id: Uuid,
    pub(super) incident_id: Uuid,
    /// Who wrote it, when that is known.
    pub(super) by: Option<Uuid>,
    pub(super) people: Vec<Uuid>,
    pub(super) place: Place,
    pub(super) text: String,
}

/// A comment that mentions people, with those it mentions and those who were told before, as
/// they stand in its row.
#[derive(Debug)]
struct Comment {
    id: Uuid,
    mentioned: Option<Value>,
    told: Option<Value>,
    /// Whom to tell.
    mentions: Mentions,
}

impl<'r> FromRow<'r, PgRow> for Comment {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        let mentioned: Option<Value> = row.try_get("mentionedUserIds")?;
        let told: Option<Value> = row.try_get("notifiedUserIds")?;
        let told_before = parse_uuid_array_json(told.as_ref());
        let mut people = parse_uuid_array_json(mentioned.as_ref());
        people.retain(|person| !told_before.contains(person));
        Ok(Self {
            id: row.try_get("_id")?,
            mentions: Mentions {
                project_id: row.try_get("projectId")?,
                incident_id: row.try_get("incidentId")?,
                by: row.try_get("createdByUserId")?,
                people,
                place: Place::Comment,
                text: row
                    .try_get::<Option<String>, _>("note")?
                    .unwrap_or_default(),
            },
            mentioned,
            told,
        })
    }
}

/// What the messages about a mention say.
#[derive(Debug, Clone, Default)]
pub(super) struct Facts {
    pub(super) title: Option<String>,
    pub(super) number: Option<i32>,
    pub(super) number_with_prefix: Option<String>,
    pub(super) project_name: Option<String>,
    /// The person who wrote it, by name or else by address.
    pub(super) mentioned_by: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for Facts {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            title: row.try_get("title")?,
            number: row.try_get("incidentNumber")?,
            number_with_prefix: row.try_get("incidentNumberWithPrefix")?,
            project_name: row.try_get("projectName")?,
            mentioned_by: row.try_get("mentionedBy")?,
        })
    }
}

/// The text of a postmortem mentions people, who are to be told once those who wrote it are done.
#[async_trait]
impl Notice for PostmortemMentionDispatch {
    const JOB: &'static str = POSTMORTEM_MENTION_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Postmortem;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let id = |id: &str| Uuid::parse_str(id).ok();
        let (Some(project_id), Some(incident_id)) = (id(&self.project_id), id(&self.incident_id))
        else {
            return Ok(());
        };
        let mentions = Mentions {
            project_id,
            incident_id,
            by: self.mentioned_by_user_id.as_deref().and_then(id),
            people: self.user_ids.iter().filter_map(|one| id(one)).collect(),
            place: Place::Postmortem,
            text: self.context_text.clone(),
        };
        tell_mentioned(deps, telling, &mentions).await
    }
}

/// A comment on a postmortem mentions people who are to be told.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct CommentMentionNotice {
    comment: Uuid,
    people: Vec<Uuid>,
}

#[async_trait]
impl Notice for CommentMentionNotice {
    const JOB: &'static str = "PostmortemComment:TellMentioned";
    const DOMAIN: JobDomain = JobDomain::Postmortem;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let comment: Option<Comment> = sqlx::query_as(
            r#"SELECT "_id", "projectId", "incidentId", "createdByUserId", "note",
                      "mentionedUserIds", "notifiedUserIds"
               FROM "IncidentPostmortemComment" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.comment)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some(comment) = comment else {
            return Ok(());
        };
        // Whom it does not mention any more is told nothing.
        let mentioned = parse_uuid_array_json(comment.mentioned.as_ref());
        let mut people = self.people.clone();
        people.retain(|person| mentioned.contains(person));
        let mentions = Mentions {
            people,
            ..comment.mentions
        };
        tell_mentioned(deps, telling, &mentions).await
    }
}

/// Tells the people of `mentions`.
async fn tell_mentioned(
    deps: &ExecutorDeps,
    telling: &mut Telling<'_>,
    mentions: &Mentions,
) -> Result<(), HandlerError> {
    let messages = messages(deps, mentions).await?;
    let service = UserNotificationService::from_executor_deps(deps);
    telling.tell_people(&service, messages, false).await;
    Ok(())
}

/// Notes the people that comments mention and who were not told yet as told, the oldest comment
/// first, and owes it to them: how many comments it took.
pub(super) async fn send_postmortem_mention_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let comments: Vec<Comment> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "incidentId", "createdByUserId", "note",
                  "mentionedUserIds", "notifiedUserIds"
           FROM "IncidentPostmortemComment"
           WHERE "isMentionNotificationPending" AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
    )
    .bind(COMMENTS_PER_RUN)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let mut taken = 0;
    for comment in comments {
        if deadline.has_passed() {
            break;
        }
        let notice = CommentMentionNotice {
            comment: comment.id,
            people: comment.mentions.people,
        };
        let name = format!("postmortem-comment:{}:{}", comment.id, Uuid::new_v4());
        let owed = (!notice.people.is_empty()).then(|| notice.owed(name));
        let mark = sqlx::query(
            r#"UPDATE "IncidentPostmortemComment"
               SET "isMentionNotificationPending" = FALSE,
                   "notifiedUserIds" = (
                       SELECT COALESCE(jsonb_agg(DISTINCT "id"), '[]'::jsonb)
                       FROM jsonb_array_elements(
                           COALESCE("notifiedUserIds", '[]'::jsonb)
                           || COALESCE("mentionedUserIds", '[]'::jsonb)
                       ) AS "told"("id")
                   ),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "isMentionNotificationPending" AND "deletedAt" IS NULL
                 AND "mentionedUserIds" IS NOT DISTINCT FROM $2::jsonb
                 AND "notifiedUserIds" IS NOT DISTINCT FROM $3::jsonb"#,
        )
        .bind(comment.id)
        .bind(comment.mentioned)
        .bind(comment.told);
        // Another worker may have taken it first, or it was edited since: the next run reads it.
        let is_taken = change_owing(&deps.pool, mark, owed.as_ref()).await;
        taken += u64::from(is_taken.map_err(failed)?);
    }
    Ok(taken)
}

/// What everybody is told that is told of `mentions`.
async fn messages(
    deps: &ExecutorDeps,
    mentions: &Mentions,
) -> Result<Vec<SendUserNotificationRequest>, HandlerError> {
    let people = who_is_told(deps, mentions).await?;
    if people.is_empty() {
        return Ok(Vec::new());
    }
    let Some(facts) = facts(deps, mentions).await? else {
        return Ok(Vec::new());
    };
    let base_url = deps.public_base_url();
    Ok(people
        .into_iter()
        .map(|person| message_to(person, mentions, &facts, &base_url))
        .collect())
}

/// The people to tell, each once: not the one who mentions them, and nobody who may not read the
/// incident (`getRecipients`).
async fn who_is_told(deps: &ExecutorDeps, mentions: &Mentions) -> Result<Vec<Uuid>, HandlerError> {
    let mut seen: HashSet<Uuid> = mentions.by.into_iter().collect();
    let mut told = Vec::new();
    for &person in &mentions.people {
        let (incident, project) = (mentions.incident_id, mentions.project_id);
        if !seen.insert(person)
            || !may_read(deps, person, "Incident", incident, project)
                .await
                .map_err(failed)?
        {
            continue;
        }
        // The event is newer than most members, and one without a setting is told nothing.
        UserNotificationService::ensure_postmortem_mention_setting(&deps.pool, project, person)
            .await
            .map_err(failed)?;
        told.push(person);
    }
    Ok(told)
}

/// What the messages say, unless the incident is gone (`getFacts`).
async fn facts(deps: &ExecutorDeps, mentions: &Mentions) -> Result<Option<Facts>, HandlerError> {
    sqlx::query_as(
        r#"SELECT i."title", i."incidentNumber", i."incidentNumberWithPrefix",
                  p."name" AS "projectName",
                  COALESCE(NULLIF(TRIM(u."name"), ''), u."email") AS "mentionedBy"
           FROM "Incident" i
           JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "User" u ON u."_id" = $3 AND u."deletedAt" IS NULL
           WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
    )
    .bind(mentions.incident_id)
    .bind(mentions.project_id)
    .bind(mentions.by)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)
}

/// The words a message quotes: on one line, cut to what a message holds (`getMentionExcerpt`).
pub(super) fn excerpt(text: &str) -> String {
    let lines: Vec<&str> = text
        .split('\n')
        .map(js::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let flat = lines.join(" ");
    if js::utf16_len(&flat) <= LONGEST_EXCERPT {
        return flat;
    }
    let start = js::substring(&flat, LONGEST_EXCERPT - 1);
    format!("{}…", js::trim_end(&start))
}

/// What `person` is told, one message for each channel (`buildMessages`). Nothing goes out by
/// WhatsApp, which takes approved templates alone and has none for this.
pub(super) fn message_to(
    person: Uuid,
    mentions: &Mentions,
    facts: &Facts,
    base_url: &str,
) -> SendUserNotificationRequest {
    let text = |value: &Option<String>| value.clone().filter(|value| !value.trim().is_empty());
    let number = text(&facts.number_with_prefix).or_else(|| Some(format!("#{}", facts.number?)));
    let label = match number {
        Some(number) => format!("Incident {number}"),
        None => "An incident".to_string(),
    };
    let incident = match text(&facts.title) {
        Some(title) => format!("{label} ({title})"),
        None => label.clone(),
    };
    let project = text(&facts.project_name).unwrap_or_else(|| "OneUptime".to_string());
    let by = text(&facts.mentioned_by).unwrap_or_else(|| "Someone".to_string());
    let place = match mentions.place {
        Place::Comment => "a comment on the postmortem",
        Place::Postmortem => "the postmortem",
    };
    let excerpt = excerpt(&mentions.text);
    let subject = format!("{by} mentioned you in the postmortem of {incident}");
    let mut said = format!("{by} mentioned you in {place} of {incident}, in the project {project}");
    let push_body = if excerpt.is_empty() {
        said.push('.');
        format!("In the postmortem of {incident}. Click to open it.")
    } else {
        said.push_str(&format!(": \"{excerpt}\""));
        format!("{incident}: {excerpt}")
    };
    let url = format!(
        "{}/dashboard/{}/incidents/{}/postmortem",
        base_url.trim_end_matches('/'),
        mentions.project_id,
        mentions.incident_id
    );
    let link = escape_html(&url);
    let push = OwnerPush::generic(format!("{by} mentioned you"), push_body, Some(&url))
        .with_tag(format!("postmortem-mention-{}", mentions.incident_id));
    // Whoever can comment writes the excerpt.
    let email = format!(
        r#"{} You can open the postmortem here: <a href="{link}">{link}</a>"#,
        escape_html(&said)
    );
    let mut vars = Map::from_iter([
        ("subject".to_string(), json!(subject)),
        ("message".to_string(), json!(email)),
    ]);
    push.carry_data_in(&mut vars);
    let open = FeedMarkdown::link(MarkdownArg::Text("Open the postmortem"), &url);
    let chat = FeedMarkdown::builder()
        .lit("🔔 **")
        .text(&subject)
        .lit("**\n\n")
        .text(&said)
        .lit(" ")
        .markdown(&open)
        .build();
    SendUserNotificationRequest {
        project_id: mentions.project_id,
        user_id: person,
        event_type: EVENT_POSTMORTEM_MENTION.to_string(),
        channels: NotificationChannelsScope::All,
        sms_message: sms(&format!("{subject}.")),
        call_message: call(&format!(
            "{by} mentioned you in the postmortem of {label}, in the project {project}."
        )),
        push_title: push.title,
        push_body: push.body,
        push_url: push.url,
        whatsapp: None,
        telegram_html: Some(format!(
            "🔔 <b>{}</b>\n\n{} {link}",
            escape_html(&subject),
            escape_html(&said)
        )),
        workspace_markdown: Some(chat.into_string()),
        about: NotificationAbout {
            project_id: Some(mentions.project_id),
            user_id: Some(person),
            incident_id: Some(mentions.incident_id),
            ..NotificationAbout::default()
        },
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
    }
}

#[cfg(test)]
mod tests;
