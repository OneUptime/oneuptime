//! What an incident's owners are told when its SLA is breached: Node's
//! `IncidentSlaBreachNotice` (`Common/Server/Utils/Incident/IncidentSlaBreachNotice.ts`), and
//! the part of `IncidentSla:CheckSlaBreaches` that tells them (`sendBreachNotification`).
//!
//! An SLA rule gives an incident a response deadline (it is acknowledged by then) and a
//! resolution deadline (it is resolved by then). When one passes, the incident's owners - the
//! project's owners when it has none - are told, on every channel each of them has on for
//! "Incident SLA breached", in words of its own:
//!
//! - email: `IncidentOwnerSlaBreached.hbs`, with the missed deadline in the reader's own time
//!   zone and clock;
//! - SMS: `OneUptime: Incident INC-42 (Checkout is down) missed its SLA resolution deadline.`
//!   and how to turn such messages off;
//! - call: the same sentence, read out, and how to stop these calls;
//! - push: "SLA breached: Incident INC-42" over "Checkout is down - missed its SLA resolution
//!   deadline.";
//! - WhatsApp: Meta's approved "still open" reminder template.
//!
//! Somebody who has no setting for the event yet gets one first, on the channels they had on
//! for "Incident created", which breaches were sent through before.
//!
//! A job of its own tells them ([`TELL_OWNERS_OF_BREACH_JOB`]). It is queued in the transaction
//! that marks the deadline as missed, and is tried again until each of them was told, once. Node
//! marked it first and told them then, so what failed in between was told to nobody.

use crate::sla::{IncidentSlaBreachType, IncidentSlaRecord};
use chrono::{DateTime, Utc};
use futures::{stream, StreamExt};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{make_update, OwnUpdate};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::{build_whatsapp_template_message, WhatsAppTemplateId};
use ou_workers::cron::HandlerError;
use ou_workers::executors::owner_notifications::{
    format_open_duration, owners_told, resolve_resource_owners, start_telling_owner,
    DeliveryRowParams, OwnerDeliveryOutcome, Settled,
};
use ou_workers::executors::support::{failed, ExecutorDeps};
use ou_workers::owner_words::PUSH_REQUIRE_INTERACTION_VAR;
use ou_workers::queues::QueueName;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload, EVENT_INCIDENT_SLA_BREACHED,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// The job that tells the incident's owners of a missed deadline.
pub const TELL_OWNERS_OF_BREACH_JOB: &str = "IncidentSla:TellOwnersOfBreach";

/// What the owners' `OwnerNotificationDelivery` rows call the notice.
const SLA_BREACHED: &str = "IncidentSlaBreached";

/// How many owners are told at the same time: one whose webhook is away holds up no other.
const OWNERS_TOLD_AT_ONCE: usize = 10;

/// Which deadline an incident missed (`IncidentSlaBreachType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlaBreachType {
    /// Nobody acknowledged it in time.
    Response,
    /// It was not resolved in time.
    Resolution,
}

impl SlaBreachType {
    /// `"response"` or `"resolution"`, as the notice words it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Response => "response",
            Self::Resolution => "resolution",
        }
    }

    /// The number that the notice of a missed `deadline` has among those of its SLA: even for a
    /// response deadline and odd for a resolution one, by the deadline's minute. An SLA that moves
    /// to another rule gets other deadlines, and its owners are told of each.
    fn occurrence_at(self, deadline: DateTime<Utc>) -> Option<i32> {
        let minute = i32::try_from(deadline.timestamp().div_euclid(60)).ok()?;
        let is_resolution = i32::from(self == Self::Resolution);
        minute.checked_mul(2)?.checked_add(is_resolution)
    }
}

/// What the notice says of the breach and its incident (`IncidentSlaBreachFacts`).
#[derive(Debug, Clone, PartialEq)]
pub struct SlaBreachFacts {
    /// Which deadline was missed.
    pub breach_type: SlaBreachType,
    /// When the missed deadline was, when the SLA said.
    pub deadline: Option<DateTime<Utc>>,
    /// The SLA rule's name.
    pub sla_rule_name: Option<String>,
    /// The incident's title.
    pub incident_title: String,
    /// The incident's number.
    pub incident_number: Option<i32>,
    /// The incident's number with its prefix ("INC-42").
    pub incident_number_with_prefix: Option<String>,
    /// The project's name.
    pub project_name: String,
    /// The incident's current state, and its colour.
    pub current_state_name: Option<String>,
    /// The state's colour.
    pub current_state_color: Option<String>,
    /// The incident's severity, and its colour.
    pub severity_name: Option<String>,
    /// The severity's colour.
    pub severity_color: Option<String>,
    /// When the incident was declared, or created.
    pub opened_at: Option<DateTime<Utc>>,
    /// The incident's page in the Dashboard.
    pub incident_view_link: String,
    /// When the breach was found: one moment for every owner told of it.
    pub now: DateTime<Utc>,
}

/// Whom the notice is for (`IncidentSlaBreachRecipient`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlaBreachRecipient {
    /// Their time zone.
    pub timezone: Option<String>,
    /// Their 12- or 24-hour clock.
    pub clock_format: Option<String>,
    /// Whether they are told as one of the incident's owners, not as one of the project's.
    pub is_owner: bool,
}

/// `getIncidentNumberText`: "INC-42", "#42", or "" for an incident without a number.
pub fn incident_number_text(facts: &SlaBreachFacts) -> String {
    match facts.incident_number_with_prefix.as_deref() {
        Some(prefixed) if !prefixed.is_empty() => prefixed.to_string(),
        _ => facts
            .incident_number
            .map(|number| format!("#{number}"))
            .unwrap_or_default(),
    }
}

/// `getIncidentIdentifier`: "INC-42 (Checkout is down)", or the title alone.
pub fn incident_identifier(facts: &SlaBreachFacts) -> String {
    let number = incident_number_text(facts);
    if number.is_empty() {
        facts.incident_title.clone()
    } else {
        format!("{number} ({})", facts.incident_title)
    }
}

/// `getDeadlineLabel`: the email's row for the missed deadline.
pub fn deadline_label(breach_type: SlaBreachType) -> &'static str {
    match breach_type {
        SlaBreachType::Response => "Response Deadline:",
        SlaBreachType::Resolution => "Resolution Deadline:",
    }
}

/// `getBreachSentence`: what missing the deadline means, in a sentence of the email.
pub fn breach_sentence(breach_type: SlaBreachType) -> &'static str {
    match breach_type {
        SlaBreachType::Response => {
            "Nobody acknowledged this incident before its SLA response deadline."
        }
        SlaBreachType::Resolution => {
            "This incident was not resolved before its SLA resolution deadline."
        }
    }
}

/// `getOpenDuration`: how long the incident has been open when the breach was found.
pub fn open_duration(facts: &SlaBreachFacts) -> String {
    facts
        .opened_at
        .map(|opened_at| format_open_duration((facts.now - opened_at).num_seconds()))
        .unwrap_or_default()
}

/// `getMessages`: everything one recipient is told, on each channel.
pub fn breach_request(
    facts: &SlaBreachFacts,
    recipient: &SlaBreachRecipient,
    project_id: Uuid,
    user_id: Uuid,
    incident_id: Uuid,
) -> SendUserNotificationRequest {
    let breach_word = facts.breach_type.as_str();
    let number_text = incident_number_text(facts);
    let identifier = incident_identifier(facts);
    let state_name = facts
        .current_state_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Open".to_string());
    let open_for = open_duration(facts);
    let missed = format!("Incident {identifier} missed its SLA {breach_word} deadline.");

    let mut vars = Map::new();
    let mut set = |name: &str, value: String| {
        vars.insert(name.to_string(), Value::String(value));
    };
    set("incidentTitle", facts.incident_title.clone());
    set("incidentNumber", number_text.clone());
    set("projectName", facts.project_name.clone());
    set(
        "deadlineLabel",
        deadline_label(facts.breach_type).to_string(),
    );
    set(
        "breachSentence",
        breach_sentence(facts.breach_type).to_string(),
    );
    set(
        "deadline",
        facts
            .deadline
            .map(|deadline| {
                // In the reader's time zone, or in Node's six when they chose none, on their
                // clock (`getDateAsFormattedHTMLInMultipleTimezones`).
                let zones: Vec<&str> = recipient.timezone.as_deref().into_iter().collect();
                crate::node_dates::dates_in_timezones(
                    deadline,
                    &zones,
                    crate::node_dates::prefers_twelve_hour(recipient.clock_format.as_deref()),
                )
                .join("<br/>")
            })
            .unwrap_or_default(),
    );
    set(
        "slaRuleName",
        facts.sla_rule_name.clone().unwrap_or_default(),
    );
    set("currentState", state_name.clone());
    for (name, value) in ou_notifications::email_color::template_variables(
        "currentState",
        facts.current_state_color.as_deref(),
    ) {
        set(&name, value);
    }
    set("openDuration", open_for.clone());
    set(
        "incidentSeverity",
        facts.severity_name.clone().unwrap_or_default(),
    );
    for (name, value) in ou_notifications::email_color::template_variables(
        "incidentSeverity",
        facts.severity_color.as_deref(),
    ) {
        set(&name, value);
    }
    set("incidentViewLink", facts.incident_view_link.clone());
    if recipient.is_owner {
        set("isOwner", "true".to_string());
    }
    vars.insert(PUSH_REQUIRE_INTERACTION_VAR.to_string(), Value::Bool(true));

    let number_part = if number_text.is_empty() {
        String::new()
    } else {
        format!("{number_text} ")
    };
    let subject = format!(
        "[SLA breached] Incident {number_part}missed its {breach_word} deadline - {}",
        facts.incident_title
    );
    let whatsapp = build_whatsapp_template_message(
        WhatsAppTemplateId::IncidentReminderOwnerNotification,
        [
            ("incident_title", facts.incident_title.clone()),
            ("incident_state", state_name),
            (
                "incident_number",
                facts
                    .incident_number
                    .map(|number| number.to_string())
                    .unwrap_or_default(),
            ),
            (
                "elapsed_time",
                if open_for.is_empty() {
                    "less than a minute".to_string()
                } else {
                    open_for
                },
            ),
            ("incident_link", facts.incident_view_link.clone()),
        ],
    );

    SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_SLA_BREACHED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            // A title is a person's text: never read as template syntax.
            is_subject_literal: true,
            template_type: Some("IncidentOwnerSlaBreached.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: build_notification_sms(&missed),
        call_message: format!(
            "This is a message from OneUptime. {missed} Please check the incident in the OneUptime Dashboard. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push_title: format!("SLA breached: Incident {number_text}")
            .trim()
            .to_string(),
        push_body: format!(
            "{} - missed its SLA {breach_word} deadline.",
            facts.incident_title
        ),
        push_url: Some(facts.incident_view_link.clone()),
        whatsapp: Some(UserWhatsAppPayload {
            template_key: whatsapp.template_key,
            body_template: whatsapp.body_template,
            var_order: whatsapp.ordered_param_names,
            vars: whatsapp.variables,
            preview_text: whatsapp.preview_text,
        }),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_id: Some(incident_id),
            ..NotificationAbout::default()
        },
    }
}

/// A deadline an SLA missed, as the job that tells of it is handed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MissedDeadline {
    incident_sla_id: Uuid,
    breach_type: SlaBreachType,
    deadline: Option<DateTime<Utc>>,
    /// When it was found.
    found_at: DateTime<Utc>,
    /// Its number among the notices of the SLA. A job that a version before this one queued has
    /// none.
    occurrence: Option<i32>,
}

impl MissedDeadline {
    /// That `sla`, whose id is `sla_id`, has `missed` a deadline, as was found at `found_at`.
    pub(crate) fn new(
        sla_id: Uuid,
        sla: &IncidentSlaRecord,
        missed: IncidentSlaBreachType,
        found_at: DateTime<Utc>,
    ) -> Self {
        let (breach_type, deadline) = match missed {
            IncidentSlaBreachType::Response => (SlaBreachType::Response, sla.response_deadline),
            IncidentSlaBreachType::Resolution => {
                (SlaBreachType::Resolution, sla.resolution_deadline)
            }
        };
        Self {
            incident_sla_id: sla_id,
            breach_type,
            deadline,
            found_at,
            occurrence: deadline.and_then(|deadline| breach_type.occurrence_at(deadline)),
        }
    }

    /// The number of the notice among those of its SLA: each is told of once.
    fn occurrence(&self) -> i32 {
        self.occurrence.unwrap_or(match self.breach_type {
            SlaBreachType::Response => 1,
            SlaBreachType::Resolution => 2,
        })
    }

    /// The job that tells of it, to be queued with the write that marks it.
    pub(crate) fn job(&self) -> JobWithRecord {
        JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!(
                "incident-sla-breach-{}-{}",
                self.incident_sla_id,
                self.occurrence()
            ),
            payload: json!({ "jobName": TELL_OWNERS_OF_BREACH_JOB, "data": self }),
            held_for: Duration::ZERO,
        }
    }
}

/// A missed deadline, and what its owners are told of it.
struct Breach {
    missed: MissedDeadline,
    project_id: Uuid,
    incident_id: Uuid,
    facts: SlaBreachFacts,
}

/// Runs the job: tells the incident's owners - the project's owners when it has none - each once,
/// and on every channel they have on for the event. Fails when one of them could not be told, or
/// what it takes not be read: the next try tells those. How many it told.
pub(crate) async fn tell_owners(deps: &ExecutorDeps, payload: &Value) -> Result<u64, HandlerError> {
    let data = payload.get("data").unwrap_or(payload);
    let missed = MissedDeadline::deserialize(data).map_err(failed)?;
    let pool = &deps.pool;
    let breach = Breach::read(pool, &deps.public_base_url(), missed).await;
    let Some(breach) = breach.map_err(failed)? else {
        return Ok(0);
    };
    let (owners, are_project_owners) = resolve_resource_owners(
        pool,
        breach.project_id,
        "IncidentOwnerUser",
        "IncidentOwnerTeam",
        "incidentId",
        breach.incident_id,
        true,
    )
    .await
    .map_err(failed)?;

    let notifications = &UserNotificationService::from_executor_deps(deps);
    let started: Vec<_> = stream::iter(owners)
        .map(|user_id| breach.tell(pool, notifications, user_id, are_project_owners))
        .buffer_unordered(OWNERS_TOLD_AT_ONCE)
        .collect()
        .await;
    let (told, not_told) = owners_told(started).await;
    if told > 0 {
        breach.note_when_told(deps).await.map_err(failed)?;
    }
    if not_told.is_empty() {
        return Ok(told);
    }
    Err(HandlerError::Failed(format!(
        "{} of the owners of incident {} could not be told that it missed its SLA {} deadline: {}",
        not_told.len(),
        breach.incident_id,
        missed.breach_type.as_str(),
        not_told.join("; ")
    )))
}

impl Breach {
    /// Reads what the notice of `missed` says; none when the incident or its SLA is gone.
    async fn read(
        pool: &PgPool,
        base_url: &str,
        missed: MissedDeadline,
    ) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT s."projectId", s."incidentId", r."name" AS "ruleName",
                      i."title", i."incidentNumber", i."incidentNumberWithPrefix",
                      COALESCE(i."declaredAt", i."createdAt") AS "openedAt",
                      p."name" AS "projectName",
                      st."name" AS "stateName", st."color" AS "stateColor",
                      sev."name" AS "severityName", sev."color" AS "severityColor"
               FROM "IncidentSla" s
               JOIN "Incident" i ON i."_id" = s."incidentId" AND i."deletedAt" IS NULL
               LEFT JOIN "IncidentSlaRule" r
                 ON r."_id" = s."incidentSlaRuleId" AND r."deletedAt" IS NULL
               LEFT JOIN "Project" p ON p."_id" = i."projectId"
               LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               WHERE s."_id" = $1 AND s."deletedAt" IS NULL"#,
        )
        .bind(missed.incident_sla_id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column);
        let project_id: Uuid = row.try_get("projectId")?;
        let incident_id: Uuid = row.try_get("incidentId")?;
        Ok(Some(Self {
            missed,
            project_id,
            incident_id,
            facts: SlaBreachFacts {
                breach_type: missed.breach_type,
                deadline: missed.deadline,
                sla_rule_name: text("ruleName")?,
                incident_title: text("title")?.unwrap_or_default(),
                incident_number: row.try_get("incidentNumber")?,
                incident_number_with_prefix: text("incidentNumberWithPrefix")?,
                project_name: text("projectName")?.unwrap_or_default(),
                current_state_name: text("stateName")?,
                current_state_color: text("stateColor")?,
                severity_name: text("severityName")?,
                severity_color: text("severityColor")?,
                opened_at: row.try_get("openedAt")?,
                incident_view_link: format!(
                    "{base_url}/dashboard/{project_id}/incidents/{incident_id}"
                ),
                now: missed.found_at,
            },
        }))
    }

    /// Begins to tell one of the owners, unless they were told.
    async fn tell(
        &self,
        pool: &PgPool,
        notifications: &UserNotificationService,
        user_id: Uuid,
        is_project_owner: bool,
    ) -> Result<Result<Settled, OwnerDeliveryOutcome>, sqlx::Error> {
        let clock: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "timezone", "clockFormat" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
        let (timezone, clock_format) = clock.unwrap_or_default();
        UserNotificationService::ensure_incident_sla_breached_setting(
            pool,
            self.project_id,
            user_id,
        )
        .await?;
        let recipient = SlaBreachRecipient {
            timezone,
            clock_format,
            is_owner: !is_project_owner,
        };
        let request = breach_request(
            &self.facts,
            &recipient,
            self.project_id,
            user_id,
            self.incident_id,
        );
        let row = DeliveryRowParams {
            project_id: self.project_id,
            kind: SLA_BREACHED,
            resource_id: self.incident_id,
            event_id: self.missed.incident_sla_id,
            occurrence: self.missed.occurrence(),
            user_id,
            is_project_owner,
            writes_feed: false,
            now: Utc::now(),
        };
        Ok(start_telling_owner(pool, notifications, &row, &request).await)
    }

    /// Writes on the SLA when its owners were first told of a deadline it missed.
    async fn note_when_told(&self, deps: &ExecutorDeps) -> Result<(), sqlx::Error> {
        let sla_id = self.missed.incident_sla_id;
        let note = OwnUpdate {
            table_name: "IncidentSla",
            id: sla_id,
            project_id: Some(self.project_id),
            columns: &["breachNotificationSentAt"],
            is_bookkeeping: true,
        };
        let noted = make_update(Some(&deps.service), &deps.pool, note, move |conn| {
            Box::pin(async move {
                let noted = sqlx::query(
                    r#"UPDATE "IncidentSla"
                       SET "breachNotificationSentAt" = NOW(), "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "breachNotificationSentAt" IS NULL
                         AND "deletedAt" IS NULL"#,
                )
                .bind(sla_id)
                .execute(conn)
                .await?;
                Ok(noted.rows_affected() > 0)
            })
        });
        noted.await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sla::IncidentSlaStatus;
    use chrono::TimeZone;
    use std::collections::BTreeSet;

    fn facts(breach_type: SlaBreachType) -> SlaBreachFacts {
        let now = Utc
            .with_ymd_and_hms(2026, 3, 1, 12, 0, 0)
            .single()
            .unwrap_or_default();
        SlaBreachFacts {
            breach_type,
            deadline: Some(now),
            sla_rule_name: Some("Sev 1 SLA".to_string()),
            incident_title: "Checkout is down".to_string(),
            incident_number: Some(42),
            incident_number_with_prefix: Some("INC-42".to_string()),
            project_name: "Acme".to_string(),
            current_state_name: Some("Investigating".to_string()),
            current_state_color: Some("#facc15".to_string()),
            severity_name: Some("Critical".to_string()),
            severity_color: Some("#dc2626".to_string()),
            opened_at: Some(now - chrono::Duration::minutes(125)),
            incident_view_link: "https://oneuptime.test/dashboard/p/incidents/i".to_string(),
            now,
        }
    }

    #[test]
    fn a_breach_is_worded_as_nodes_notice_words_it() {
        let request = breach_request(
            &facts(SlaBreachType::Resolution),
            &SlaBreachRecipient {
                timezone: None,
                clock_format: None,
                is_owner: true,
            },
            Uuid::nil(),
            Uuid::nil(),
            Uuid::nil(),
        );
        assert_eq!(
            request.email_envelope.subject,
            "[SLA breached] Incident INC-42 missed its resolution deadline - Checkout is down"
        );
        assert_eq!(
            request.sms_message,
            "OneUptime: Incident INC-42 (Checkout is down) missed its SLA resolution deadline. Turn off in User Settings > Notification Settings."
        );
        assert_eq!(
            request.call_message,
            "This is a message from OneUptime. Incident INC-42 (Checkout is down) missed its SLA resolution deadline. Please check the incident in the OneUptime Dashboard. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        );
        assert_eq!(request.push_title, "SLA breached: Incident INC-42");
        assert_eq!(
            request.push_body,
            "Checkout is down - missed its SLA resolution deadline."
        );
        let vars = &request.email_envelope.vars;
        assert_eq!(vars["deadlineLabel"], "Resolution Deadline:");
        assert_eq!(
            vars["breachSentence"],
            "This incident was not resolved before its SLA resolution deadline."
        );
        assert_eq!(vars["slaRuleName"], "Sev 1 SLA");
        assert_eq!(vars["openDuration"], "2\u{a0}hours, 5\u{a0}minutes");
        assert_eq!(vars["currentStateColor"], "#facc15");
        assert_ne!(vars["currentStateTextColor"], "#facc15");
        assert_eq!(vars["isOwner"], "true");
        // A browser keeps it on the screen until it is closed.
        assert_eq!(vars[PUSH_REQUIRE_INTERACTION_VAR], true);
        let whatsapp = request.whatsapp;
        assert_eq!(
            whatsapp.as_ref().map(|w| w.template_key.as_str()),
            Some("oneuptime_incident_reminder_owner_notification")
        );
        assert_eq!(
            whatsapp
                .as_ref()
                .and_then(|w| w.vars.get("incident_number"))
                .map(String::as_str),
            Some("42")
        );
        assert_eq!(
            whatsapp
                .as_ref()
                .and_then(|w| w.vars.get("incident_state"))
                .map(String::as_str),
            Some("Investigating")
        );
    }

    #[test]
    fn a_response_breach_of_an_incident_without_a_number_or_owners() {
        let mut facts = facts(SlaBreachType::Response);
        facts.incident_number = None;
        facts.incident_number_with_prefix = None;
        facts.current_state_name = None;
        let request = breach_request(
            &facts,
            &SlaBreachRecipient::default(),
            Uuid::nil(),
            Uuid::nil(),
            Uuid::nil(),
        );
        assert_eq!(
            request.email_envelope.subject,
            "[SLA breached] Incident missed its response deadline - Checkout is down"
        );
        assert_eq!(request.push_title, "SLA breached: Incident");
        assert_eq!(
            request.email_envelope.vars["breachSentence"],
            "Nobody acknowledged this incident before its SLA response deadline."
        );
        assert_eq!(request.email_envelope.vars["currentState"], "Open");
        assert!(!request.email_envelope.vars.contains_key("isOwner"));
    }

    #[test]
    fn each_deadline_of_an_sla_has_a_notice_of_its_own() -> Result<(), serde_json::Error> {
        let started = facts(SlaBreachType::Response).now;
        let sla_id = Uuid::nil();
        let notice = |missed, minutes: i64| {
            let deadline = Some(started + chrono::Duration::minutes(minutes));
            let sla = IncidentSlaRecord {
                id: sla_id.to_string(),
                project_id: String::new(),
                incident_id: String::new(),
                incident_sla_rule_id: String::new(),
                sla_started_at: started,
                response_deadline: deadline,
                resolution_deadline: deadline,
                responded_at: None,
                resolved_at: None,
                status: IncidentSlaStatus::OnTrack,
                last_internal_note_reminder_sent_at: None,
                last_public_note_reminder_sent_at: None,
                deleted_at: None,
            };
            MissedDeadline::new(sla_id, &sla, missed, started)
        };
        // Both of the rule the SLA started with, and both of the one it moved to a minute later.
        let mut notices = Vec::new();
        for missed in [
            IncidentSlaBreachType::Response,
            IncidentSlaBreachType::Resolution,
        ] {
            notices.extend([60, 61].map(|minutes| notice(missed, minutes)));
        }
        let told: BTreeSet<i32> = notices.iter().map(MissedDeadline::occurrence).collect();
        assert_eq!(told.len(), 4, "{told:?}");
        let jobs = notices.iter().map(|notice| notice.job().idempotency_key);
        let jobs: BTreeSet<String> = jobs.collect();
        assert_eq!(jobs.len(), 4, "{jobs:?}");

        // A job is tried again as the notice it was. One that a version before this one queued was
        // the first or the second of its SLA.
        for (notice, number_before) in notices.into_iter().zip([1, 1, 2, 2]) {
            let mut data = notice.job().payload["data"].take();
            assert_eq!(MissedDeadline::deserialize(&data)?, notice);
            let number = (data.as_object_mut()).and_then(|data| data.remove("occurrence"));
            assert_eq!(number, Some(json!(notice.occurrence())));
            let before = MissedDeadline::deserialize(&data)?;
            assert_eq!(before.occurrence(), number_before);
        }
        Ok(())
    }
}
