//! Tells the owners of an incoming call policy of a call to it that reached nobody: who called,
//! why nobody picked up and who was rung on the way, in Node's words (`MissedCallNotification`),
//! on the channels each of them chose for it in their notification settings, which is email
//! unless they changed it. The write that ends such a call queues the job
//! ([`ou_notifications::missed_calls`]). An owner is told once; one whose every channel failed is
//! told by the next try of the job, which Node did not do.
//!
//! Two more jobs end the calls whose caller hung up while a text was read to them.

use crate::catalog::{JobDomain, JobKind, JobSpec};
use crate::cron::{cron_time, HandlerError, WorkerJobContext};
use crate::executors::owner_events::date_for;
use crate::executors::owner_notifications::{
    load_user_locale_prefs, owners_told, resolve_resource_owners, start_telling_owner,
    DeliveryRowParams, OwnerDeliveryOutcome, Settled, UserLocalePrefs, OWNERS_TOLD_AT_ONCE,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_words::{call, sms, OwnerPush, UNKNOWN_USER};
use crate::queues::QueueName;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_INCOMING_CALL_MISSED,
};
use chrono::{DateTime, Utc};
use futures::{stream, StreamExt};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::missed_calls::{
    self, CallEnd, MissedCallReason, END_CALL_JOB, END_FORGOTTEN_CALLS_JOB,
    TELL_OWNERS_OF_MISSED_CALL_JOB,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The jobs. Node had none: it told the owners while the provider waited for its answer, and left
/// a call open whose end no phone told of.
pub(super) static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 3] = [
    of_missed_calls(TELL_OWNERS_OF_MISSED_CALL_JOB, JobKind::OneOff),
    of_missed_calls(END_CALL_JOB, JobKind::OneOff),
    of_missed_calls(
        END_FORGOTTEN_CALLS_JOB,
        JobKind::ScheduledCron {
            schedule: cron_time::EVERY_HOUR,
            dev_schedule: None,
            run_on_startup: false,
        },
    ),
];

const fn of_missed_calls(name: &'static str, kind: JobKind) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::OwnerNotifications,
        kind,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

/// What the owners' `OwnerNotificationDelivery` rows call it.
const MISSED_CALL: &str = "IncomingCallMissed";

/// How many of the people rung the email lists, before it names how many more there were.
const ATTEMPTS_IN_THE_EMAIL: usize = 25;

/// A call that reached nobody.
#[derive(Debug, Clone)]
struct MissedCall {
    project_id: Uuid,
    policy_id: Uuid,
    /// Its log.
    id: Uuid,
    policy_name: String,
    project_name: String,
    caller: String,
    called_number: String,
    reason: MissedCallReason,
    status_message: String,
    started_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
    /// Who was rung, in that order.
    attempts: Vec<Attempt>,
    /// Its page on the Dashboard.
    link: String,
}

/// One person the call was put through to.
#[derive(Debug, Clone)]
struct Attempt {
    user: String,
    phone: String,
    /// The escalation rule that rang them; empty when it is gone.
    rule: String,
    status: String,
    rang_for_seconds: Option<i64>,
}

/// Ends the call the job names, unless it has ended. This answers how many calls that were.
pub(super) async fn end_call(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let end: CallEnd = serde_json::from_value(data.clone()).map_err(failed)?;
    end.write(&deps.pool).await.map_err(failed)
}

/// Ends the calls nobody told the end of, and answers how many.
pub(super) async fn end_forgotten_calls(deps: &ExecutorDeps) -> Result<u64, HandlerError> {
    missed_calls::end_forgotten_calls(&deps.pool, Utc::now())
        .await
        .map_err(failed)
}

/// Runs the job, and answers how many owners it told.
pub(super) async fn tell_owners(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let Some(call_log_id) = data
        .get("incomingCallLogId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Err(HandlerError::Failed(
            "the job names no incoming call log".to_string(),
        ));
    };
    let pool = &deps.pool;
    let Some(missed) = read_missed_call(pool, &deps.public_base_url(), call_log_id)
        .await
        .map_err(failed)?
    else {
        return Ok(0);
    };
    let (owners, are_project_owners) = resolve_resource_owners(
        pool,
        missed.project_id,
        "IncomingCallPolicyOwnerUser",
        "IncomingCallPolicyOwnerTeam",
        "incomingCallPolicyId",
        missed.policy_id,
        true,
    )
    .await
    .map_err(failed)?;
    if owners.is_empty() {
        tracing::warn!(
            project_id = %missed.project_id,
            incoming_call_policy_id = %missed.policy_id,
            %call_log_id,
            "Nobody can be told of a missed call: its incoming call policy has no owners, and neither has the project. Add an owner to the policy."
        );
        return Ok(0);
    }

    let service = &UserNotificationService::from_executor_deps(deps);
    let missed = &missed;
    let being_told: Vec<_> = stream::iter(owners)
        .map(|user_id| tell(pool, service, missed, user_id, are_project_owners))
        .buffer_unordered(OWNERS_TOLD_AT_ONCE)
        .collect()
        .await;
    let (told, not_told) = owners_told(being_told).await;
    if not_told.is_empty() {
        return Ok(told);
    }
    Err(HandlerError::Failed(format!(
        "{} of the owners of incoming call policy {} could not be told of missed call {call_log_id}: {}",
        not_told.len(),
        missed.policy_id,
        not_told.join("; ")
    )))
}

/// Starts to tell one of the owners, once.
async fn tell(
    pool: &PgPool,
    service: &UserNotificationService,
    missed: &MissedCall,
    user_id: Uuid,
    is_project_owner: bool,
) -> Result<Result<Settled, OwnerDeliveryOutcome>, sqlx::Error> {
    // Somebody who joined before there was this notice has not chosen how to get it: by email,
    // then, as whoever joins now.
    UserNotificationService::ensure_default_email_notification_setting(
        pool,
        missed.project_id,
        user_id,
        EVENT_INCOMING_CALL_MISSED,
    )
    .await?;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let row = DeliveryRowParams {
        project_id: missed.project_id,
        kind: MISSED_CALL,
        resource_id: missed.policy_id,
        event_id: missed.id,
        occurrence: 1,
        user_id,
        is_project_owner,
        writes_feed: false,
        now: Utc::now(),
    };
    let request = missed.request(user_id, is_project_owner, &prefs);
    Ok(start_telling_owner(pool, service, &row, &request).await)
}

/// The call `call_log_id` is the log of. `None` when it is gone, or did not end as a missed one.
async fn read_missed_call(
    pool: &PgPool,
    public_base_url: &str,
    call_log_id: Uuid,
) -> Result<Option<MissedCall>, sqlx::Error> {
    let Some(log) = sqlx::query(
        r#"SELECT log."projectId", log."incomingCallPolicyId", log."callerPhoneNumber",
                  log."routingPhoneNumber", log."status", log."statusMessage", log."startedAt",
                  log."endedAt", project."name" AS "projectName", policy."name" AS "policyName"
           FROM "IncomingCallLog" log
           INNER JOIN "Project" project
              ON project."_id" = log."projectId" AND project."deletedAt" IS NULL
           LEFT JOIN "IncomingCallPolicy" policy ON policy."_id" = log."incomingCallPolicyId"
           WHERE log."_id" = $1 AND log."deletedAt" IS NULL"#,
    )
    .bind(call_log_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let text = |column: &str| log.try_get::<Option<String>, _>(column);
    let status_message = text("statusMessage")?;
    let Some(reason) = MissedCallReason::of(
        &text("status")?.unwrap_or_default(),
        status_message.as_deref(),
    ) else {
        return Ok(None);
    };
    let project_id: Uuid = log.try_get("projectId")?;
    let policy_id: Uuid = log.try_get("incomingCallPolicyId")?;
    Ok(Some(MissedCall {
        project_id,
        policy_id,
        id: call_log_id,
        policy_name: text("policyName")?
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Incoming Call Policy".to_string()),
        project_name: text("projectName")?.unwrap_or_default(),
        caller: text("callerPhoneNumber")?.unwrap_or_default(),
        called_number: text("routingPhoneNumber")?.unwrap_or_default(),
        reason,
        status_message: status_message.unwrap_or_default(),
        started_at: log.try_get("startedAt")?,
        ended_at: log.try_get("endedAt")?,
        attempts: read_attempts(pool, call_log_id).await?,
        link: format!(
            "{public_base_url}/dashboard/{project_id}/on-call-duty/incoming-call-policies/{policy_id}/logs/{call_log_id}"
        ),
    }))
}

async fn read_attempts(pool: &PgPool, call_log_id: Uuid) -> Result<Vec<Attempt>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT item."userPhoneNumber", item."status", item."startedAt", item."endedAt",
                  "User"."name" AS "userName", "User"."email" AS "userEmail",
                  rule."name" AS "ruleName", rule."order" AS "ruleOrder"
           FROM "IncomingCallLogItem" item
           LEFT JOIN "User" ON "User"."_id" = item."userId"
           LEFT JOIN "IncomingCallPolicyEscalationRule" rule
              ON rule."_id" = item."incomingCallPolicyEscalationRuleId"
           WHERE item."incomingCallLogId" = $1 AND item."deletedAt" IS NULL
           ORDER BY item."startedAt", item."createdAt""#,
    )
    .bind(call_log_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let text = |column: &str| -> Result<String, sqlx::Error> {
                let text = row.try_get::<Option<String>, _>(column)?;
                Ok(text.unwrap_or_default().trim().to_string())
            };
            let mut user = text("userName")?;
            if user.is_empty() {
                user = text("userEmail")?;
            }
            let mut rule = text("ruleName")?;
            if rule.is_empty() {
                rule = row
                    .try_get::<Option<i32>, _>("ruleOrder")?
                    .map(|order| format!("Rule {order}"))
                    .unwrap_or_default();
            }
            Ok(Attempt {
                user,
                phone: text("userPhoneNumber")?,
                rule,
                status: text("status")?,
                rang_for_seconds: seconds_between(
                    row.try_get("startedAt")?,
                    row.try_get("endedAt")?,
                ),
            })
        })
        .collect()
}

impl MissedCall {
    fn caller(&self) -> &str {
        match self.caller.trim() {
            // How the log names a caller whose number the provider did not send.
            "" | "unknown" => "an unknown number",
            caller => caller,
        }
    }

    /// How it ended, in a few words.
    fn result(&self) -> &'static str {
        match self.reason {
            MissedCallReason::NoAnswer | MissedCallReason::EndNotTold => "Nobody answered",
            MissedCallReason::CallerHungUp => "Caller hung up before anyone answered",
            MissedCallReason::NoOneAvailable => "Nobody was available",
            MissedCallReason::PolicyDisabled => "Policy is disabled",
            MissedCallReason::Failed => "Call could not be routed",
        }
    }

    /// Who called, which policy, and how it ended.
    fn summary(&self) -> String {
        format!(
            "{} called {}. {}.",
            self.caller(),
            self.policy_name,
            self.result()
        )
    }

    /// What the caller went through, and what to look at when it is not that a line was busy.
    fn explanation(&self) -> String {
        match self.reason {
            MissedCallReason::NoAnswer => "Nobody answered. OneUptime went through the escalation rules, then played your No Answer Message to the caller and ended the call.".to_string(),
            MissedCallReason::CallerHungUp => {
                let waited = seconds_between(self.started_at, self.ended_at)
                    .map(|seconds| format!(" after waiting {}", duration(seconds)))
                    .unwrap_or_default();
                format!("The caller hung up{waited}, before anyone answered.")
            }
            MissedCallReason::EndNotTold => self.status_message.clone(),
            MissedCallReason::NoOneAvailable => "Nobody was rung. No escalation rule had an on-call user with a verified incoming call number, so OneUptime played your No One Available Message to the caller and ended the call.".to_string(),
            MissedCallReason::PolicyDisabled => "Nobody was rung because this incoming call policy is disabled. The caller was told the service is disabled and the call ended.".to_string(),
            MissedCallReason::Failed => match self.status_message.trim() {
                "" => "The call could not be routed to anyone.".to_string(),
                why => format!("The call could not be routed to anyone: {why}"),
            },
        }
    }

    /// What "IncomingCallPolicyOwnerMissedCall.hbs" shows somebody with these `prefs`.
    fn email(&self, is_project_owner: bool, prefs: &UserLocalePrefs) -> Map<String, Value> {
        let listed: Vec<Value> = self
            .attempts
            .iter()
            .take(ATTEMPTS_IN_THE_EMAIL)
            .enumerate()
            .map(|(before, attempt)| attempt.listed(before + 1))
            .collect();
        let more = self.attempts.len() - listed.len();
        let mut vars = Map::new();
        for (key, value) in [
            ("policyName", self.policy_name.clone()),
            ("projectName", self.project_name.clone()),
            ("callerPhoneNumber", self.caller().to_string()),
            ("routingPhoneNumber", self.called_number.trim().to_string()),
            ("result", self.result().to_string()),
            ("explanation", self.explanation()),
            (
                "callStartedAt",
                self.started_at
                    .map(|at| date_for(at, prefs))
                    .unwrap_or_default(),
            ),
            ("hasAttempts", (!listed.is_empty()).to_string()),
            ("hasMoreAttempts", (more > 0).to_string()),
            ("moreAttemptsCount", more.to_string()),
            ("incomingCallLogViewLink", self.link.clone()),
        ] {
            vars.insert(key.to_string(), Value::String(value));
        }
        vars.insert("attempts".to_string(), Value::Array(listed));
        if !is_project_owner {
            vars.insert("isOwner".to_string(), json!("true"));
        }
        vars
    }

    /// What `user_id` is told on every channel. Nothing on WhatsApp, which delivers only what
    /// Meta approved a template for: there is none for a missed call.
    fn request(
        &self,
        user_id: Uuid,
        is_project_owner: bool,
        prefs: &UserLocalePrefs,
    ) -> SendUserNotificationRequest {
        let summary = self.summary();
        let push = OwnerPush::generic(
            format!("Missed call to {}", self.policy_name),
            format!(
                "{} called. {}. Tap to open the call log.",
                self.caller(),
                self.result()
            ),
            Some(&self.link),
        )
        .with_tag("incoming-call-missed");
        let mut vars = self.email(is_project_owner, prefs);
        push.carry_data_in(&mut vars);
        SendUserNotificationRequest {
            project_id: self.project_id,
            user_id,
            event_type: EVENT_INCOMING_CALL_MISSED.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: format!("Missed call from {} to {}", self.caller(), self.policy_name),
                is_subject_literal: true,
                template_type: Some("IncomingCallPolicyOwnerMissedCall.hbs".to_string()),
                vars,
                body: None,
                language: prefs.language.clone(),
            },
            sms_message: sms(&format!("Missed call: {summary}")),
            call_message: call(&format!("Missed call. {summary}")),
            push_title: push.title,
            push_body: push.body,
            push_url: push.url,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(self.project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        }
    }
}

impl Attempt {
    /// How it ended: "No answer after 30 seconds", "Line busy".
    fn result(&self) -> String {
        let rang_for = self
            .rang_for_seconds
            .map(|seconds| format!(" after {}", duration(seconds)))
            .unwrap_or_default();
        match self.status.as_str() {
            "NoAnswer" => format!("No answer{rang_for}"),
            "CallerHungUp" => format!("Caller hung up{rang_for}"),
            "Busy" => "Line busy".to_string(),
            "Failed" => "Call failed".to_string(),
            "Connected" | "Completed" => "Answered".to_string(),
            "" => "Unknown".to_string(),
            status => status.to_string(),
        }
    }

    /// Its line in the email.
    fn listed(&self, position: usize) -> Value {
        let user = match self.user.as_str() {
            "" => UNKNOWN_USER,
            user => user,
        };
        let details: Vec<String> = [self.rule.clone(), self.phone.clone(), self.result()]
            .into_iter()
            .filter(|detail| !detail.is_empty())
            .collect();
        json!({
            "position": position.to_string(),
            "userName": user,
            "details": details.join(" · "),
        })
    }
}

/// The whole seconds from one moment to the other. `None` when one is missing, or they are the
/// wrong way round.
fn seconds_between(from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Option<i64> {
    let milliseconds = (to? - from?).num_milliseconds();
    let seconds = (milliseconds + 500).div_euclid(1000);
    (seconds >= 0).then_some(seconds)
}

/// "47 seconds", "2 minutes 5 seconds", "1 hour 2 minutes": seconds are noise next to hours.
fn duration(seconds: i64) -> String {
    let hours = seconds / 3600;
    let seconds_said = if hours > 0 { 0 } else { seconds % 60 };
    let units: Vec<String> = [
        (hours, "hour"),
        (seconds % 3600 / 60, "minute"),
        (seconds_said, "second"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, unit)| format!("{count} {unit}{}", if count == 1 { "" } else { "s" }))
    .collect();
    if units.is_empty() {
        "0 seconds".to_string()
    } else {
        units.join(" ")
    }
}

#[cfg(test)]
mod tests;
