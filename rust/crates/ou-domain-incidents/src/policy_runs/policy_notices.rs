//! What a person is told of an on-call policy that pages them from now on, or no longer does
//! (Node's `OnCallDutyPolicyEscalationRuleUserService`, `OnCallDutyPolicyEscalationRuleTeamService`
//! and `OnCallDutyPolicyEscalationRuleScheduleService`): when they, a team of theirs or a schedule
//! they are on call in is added to one of its escalation rules, or taken out of it.
//!
//! - Somebody whom the rule paged already, by name or through a team, is not told that it pages
//!   them; whoever is on call in a new schedule is not when the rule pages them in any way.
//! - Nobody is told that a rule no longer pages them while it still does through another row.
//! - A schedule whose next in rotation is paged tells nobody: that is the backup's turn.
//!
//! The write decides whom to tell. Each of them then has a job of their own
//! ([`TELL_ADDED_OR_REMOVED_JOB`]), which tells them through their own notification settings, on
//! every channel those turn on.

use super::rule_reach::{
    paged_through_schedule, read_overrides, PathKind, RuleIds, RuleReach, RuleTargetKind,
};
use super::schedule_handoff::{
    db_err, handoff_rule_vars, policy_link, read_members, HandoffRule, RULE_WITHOUT_NAME,
};
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use ou_workers::cron::HandlerError;
use ou_workers::executors::owner_notifications::build_whatsapp_payload;
use ou_workers::executors::support::{failed, ExecutorDeps};
use ou_workers::owner_words;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The job that tells one person that a policy pages them from now on, or no longer does.
pub(crate) const TELL_ADDED_OR_REMOVED_JOB: &str = "OnCallDutyPolicy:TellAddedOrRemoved";

/// The notification setting a person is told under when a policy pages them from now on
/// (`NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY`).
const EVENT_ADDED: &str = "When user is added to on-call policy";
/// The one they are told under when it no longer does
/// (`SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY`).
const EVENT_REMOVED: &str = "When user is removed from on-call policy";

/// `name`, or what a record without one is called.
pub(crate) fn named(name: &str) -> &str {
    let name = name.trim();
    if name.is_empty() {
        RULE_WITHOUT_NAME
    } else {
        name
    }
}

/// "escalation rule First line" and "with order 1", or "escalation rules First line and Escalate"
/// and "with orders 1 and 2".
pub(crate) fn rules_in_words(rules: &[HandoffRule]) -> (String, String) {
    let plural = if rules.len() > 1 { "s" } else { "" };
    let (mut names, mut orders) = (String::new(), String::new());
    for (name, value) in handoff_rule_vars(rules) {
        match name {
            "escalationRuleName" => names = format!("escalation rule{plural} {value}"),
            "escalationRuleOrder" => orders = format!("with order{plural} {value}"),
            _ => {}
        }
    }
    (names, orders)
}

/// What one person or more are told of one policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PolicyNotice {
    /// Whether it pages them from now on. It no longer does otherwise.
    pub(crate) pages_them: bool,
    pub(crate) project_id: Uuid,
    pub(crate) policy_id: Uuid,
    pub(crate) policy_name: String,
    /// The rules of the policy it is about, in their order. One at least.
    pub(crate) rules: Vec<HandoffRule>,
    /// What follows the policy's name in the subject, as " for team SRE".
    pub(crate) whose: String,
    /// What follows it in the text and the call, as " for team SRE and escalation rule First
    /// line with order 1."
    pub(crate) details: String,
    /// Why, as the email says it.
    pub(crate) reason: String,
    /// What the WhatsApp message says it is for, as "team SRE".
    pub(crate) context: String,
    pub(crate) team_id: Option<Uuid>,
    pub(crate) schedule_id: Option<Uuid>,
}

/// What a [`TELL_ADDED_OR_REMOVED_JOB`] is queued with.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToldPerson {
    user_id: Uuid,
    notice: PolicyNotice,
}

impl PolicyNotice {
    /// Has the workers tell it to each of `people`. What it tells of is done already, so what
    /// cannot be queued is logged.
    pub(crate) async fn queue_for(&self, pool: &PgPool, people: &[Uuid]) {
        let jobs: Vec<EnqueueJob> = people.iter().map(|person| self.job_for(*person)).collect();
        if let Err(error) = PgJobQueue::new(pool.clone()).enqueue_many(&jobs).await {
            tracing::error!(
                on_call_duty_policy_id = %self.policy_id,
                people = people.len(),
                %error,
                "Could not queue what people are told of an on-call policy that pages them, or no longer does"
            );
        }
    }

    /// The job that tells it to `person`.
    pub(crate) fn job_for(&self, person: Uuid) -> EnqueueJob {
        let data = json!({ "userId": person, "notice": self });
        EnqueueJob::new(
            "Worker",
            json!({ "jobName": TELL_ADDED_OR_REMOVED_JOB, "data": data }),
        )
    }

    /// The notice to `user_id`, on each channel, in Node's words.
    fn request(&self, user_id: Uuid, public_base_url: &str) -> SendUserNotificationRequest {
        let (event_type, done, template, push_title, whatsapp) = if self.pages_them {
            (
                EVENT_ADDED,
                "added to",
                "UserAddedToOnCallPolicy.hbs",
                "Added to On-Call Policy",
                WhatsAppTemplateId::OnCallUserAddedToPolicyNotification,
            )
        } else {
            (
                EVENT_REMOVED,
                "removed from",
                "UserRemovedFromOnCallPolicy.hbs",
                "Removed from On-Call Policy",
                WhatsAppTemplateId::OnCallUserRemovedFromPolicyNotification,
            )
        };
        let policy = named(&self.policy_name);
        let opening = format!("You have been {done} the on-call policy {policy}");
        let sentence = format!("{opening}{}", self.details);
        let link = policy_link(public_base_url, self.project_id, self.policy_id);
        let mut vars = Map::new();
        for (name, value) in handoff_rule_vars(&self.rules).into_iter().chain([
            ("onCallPolicyName", policy.to_string()),
            ("reason", self.reason.clone()),
            ("onCallPolicyViewLink", link.clone()),
        ]) {
            vars.insert(name.to_string(), Value::String(value));
        }
        SendUserNotificationRequest {
            project_id: self.project_id,
            user_id,
            event_type: event_type.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: format!("{opening}{}", self.whose),
                // Names people typed are in it: never read as template syntax.
                is_subject_literal: true,
                template_type: Some(template.to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: owner_words::sms(&sentence),
            call_message: owner_words::call(&sentence),
            push_title: push_title.to_string(),
            push_body: format!("{opening}."),
            push_url: None,
            whatsapp: Some(build_whatsapp_payload(
                whatsapp,
                &[
                    ("on_call_policy_name", policy.to_string()),
                    ("on_call_context", self.context.clone()),
                    ("policy_link", link),
                ],
            )),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(self.project_id),
                user_id: Some(user_id),
                team_id: self.team_id,
                on_call_duty_policy_id: Some(self.policy_id),
                on_call_duty_policy_escalation_rule_id: self.rules.first().map(|rule| rule.id),
                on_call_duty_policy_schedule_id: self.schedule_id,
                ..NotificationAbout::default()
            },
        }
    }
}

/// Runs one [`TELL_ADDED_OR_REMOVED_JOB`] of `data`: how many people it told, one, or none when
/// their settings turn every channel off.
pub(crate) async fn tell(deps: &ExecutorDeps, data: &Value) -> Result<u64, HandlerError> {
    let ToldPerson { user_id, notice } = ToldPerson::deserialize(data).map_err(failed)?;
    let sent = UserNotificationService::from_executor_deps(deps)
        .send_user_notification(&notice.request(user_id, &deps.public_base_url()))
        .await
        .map_err(failed)?;
    Ok(u64::from(sent.succeeded > 0))
}

/// A row of an escalation rule's people, teams or schedules, with the names it is told of in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuleRow {
    pub(crate) id: Uuid,
    pub(crate) kind: RuleTargetKind,
    pub(crate) ids: RuleIds,
    pub(crate) policy_name: String,
    pub(crate) rule_name: String,
    pub(crate) rule_order: Option<i32>,
    /// The person, team or schedule it pages, and what the team or schedule is called.
    pub(crate) target: Uuid,
    pub(crate) target_name: String,
    /// Whether it pages the next in a schedule's rotation, not whoever is on call.
    pub(crate) pages_next_in_rotation: bool,
}

impl RuleRow {
    fn notice(&self, pages_them: bool) -> PolicyNotice {
        let name = named(&self.target_name);
        // "team SRE"; nothing for somebody the rule names.
        let target = match self.kind {
            RuleTargetKind::User => None,
            RuleTargetKind::Team => Some(format!("team {name}")),
            RuleTargetKind::Schedule => Some(format!("schedule {name}")),
        };
        let whose = target
            .as_ref()
            .map(|target| format!(" for {target}"))
            .unwrap_or_default();
        let rules = vec![HandoffRule {
            id: self.ids.rule,
            name: self.rule_name.clone(),
            order: self.rule_order,
        }];
        let (rule, order) = rules_in_words(&rules);
        let reason = match (pages_them, self.kind) {
            (false, _) => {
                format!("You have been removed from the on-call policy escalation rule{whose}.")
            }
            (true, RuleTargetKind::User) => {
                "You have been added to the on-call policy escalation rule.".to_string()
            }
            (true, RuleTargetKind::Team) => format!(
                "You have been added to the on-call policy escalation rule because you are a member of the team {name}."
            ),
            (true, RuleTargetKind::Schedule) => {
                format!("You are currently on roster for schedule {name}.")
            }
        };
        PolicyNotice {
            pages_them,
            project_id: self.ids.project,
            policy_id: self.ids.policy,
            policy_name: self.policy_name.clone(),
            rules,
            details: match &target {
                Some(_) => format!("{whose} and {rule} {order}."),
                None => format!(" for {rule} {order}."),
            },
            whose,
            reason,
            context: target.unwrap_or(rule),
            team_id: (self.kind == RuleTargetKind::Team).then_some(self.target),
            schedule_id: (self.kind == RuleTargetKind::Schedule).then_some(self.target),
        }
    }
}

/// Tells whomever the new `row` pages that its policy pages them from now on, unless its rule
/// paged them before.
pub(crate) async fn tell_added(
    pool: &PgPool,
    store: &dyn OnCallStore,
    row: &RuleRow,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    if row.pages_next_in_rotation {
        return Ok(());
    }
    let is_schedule = row.kind == RuleTargetKind::Schedule;
    let reach = RuleReach::read(pool, store, row.ids, is_schedule, now).await?;
    let counts = |kind: PathKind| is_schedule || kind.lasts();
    let mut people = reach.people_of(row.id);
    people.retain(|person| !reach.paged_before(*person, row.id, counts));
    row.notice(true).queue_for(pool, &people).await;
    Ok(())
}

/// Tells whomever the `rows` that a delete took out of escalation rules paged that their policy
/// no longer does, once for each rule, unless something on the rule still pages them.
pub(crate) async fn tell_removed(
    pool: &PgPool,
    store: &dyn OnCallStore,
    rows: &[RuleRow],
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let mut reaches: HashMap<Uuid, RuleReach> = HashMap::new();
    let mut told: HashSet<(Uuid, Uuid)> = HashSet::new();
    for row in rows.iter().filter(|row| !row.pages_next_in_rotation) {
        let mut people = read_paged_by(pool, store, row, now).await?;
        if people.is_empty() {
            continue;
        }
        let rule = row.ids.rule;
        let reach = match reaches.entry(rule) {
            Entry::Occupied(read) => read.into_mut(),
            Entry::Vacant(unread) => {
                unread.insert(RuleReach::read(pool, store, row.ids, true, now).await?)
            }
        };
        people.retain(|person| !reach.pages(*person) && told.insert((rule, *person)));
        row.notice(false).queue_for(pool, &people).await;
    }
    Ok(())
}

/// The members of the project whom `row`, which is gone from its rule, would page at `now`.
async fn read_paged_by(
    pool: &PgPool,
    store: &dyn OnCallStore,
    row: &RuleRow,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, DomainError> {
    let mut people: Vec<Uuid> = match row.kind {
        RuleTargetKind::User => vec![row.target],
        RuleTargetKind::Team => sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" IS NOT NULL
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(row.ids.project)
        .bind(row.target)
        .fetch_all(pool)
        .await
        .map_err(db_err)?,
        RuleTargetKind::Schedule => {
            let overrides = read_overrides(store, row.ids.project).await?;
            paged_through_schedule(store, &overrides, row.ids.policy, row.target, false, now)
                .await?
                .into_iter()
                .collect()
        }
    };
    let members = read_members(pool, row.ids.project, &people)
        .await
        .map_err(db_err)?;
    people.retain(|person| members.contains(person));
    Ok(people)
}

#[cfg(test)]
mod tests {
    use super::{RuleIds, RuleRow, RuleTargetKind, ToldPerson, EVENT_ADDED, EVENT_REMOVED};
    use serde::Deserialize as _;
    use serde_json::json;
    use uuid::Uuid;

    const PROJECT: Uuid = Uuid::from_u128(1);
    const POLICY: Uuid = Uuid::from_u128(2);
    const RULE: Uuid = Uuid::from_u128(3);
    const TARGET: Uuid = Uuid::from_u128(4);
    const ADA: Uuid = Uuid::from_u128(5);

    fn row(kind: RuleTargetKind, target_name: &str) -> RuleRow {
        RuleRow {
            id: Uuid::from_u128(6),
            kind,
            ids: RuleIds {
                project: PROJECT,
                policy: POLICY,
                rule: RULE,
            },
            policy_name: "Payments".to_string(),
            rule_name: "First line".to_string(),
            rule_order: Some(1),
            target: TARGET,
            target_name: target_name.to_string(),
            pages_next_in_rotation: false,
        }
    }

    #[test]
    fn a_person_reads_which_policy_pages_them_now_and_why_on_every_channel() -> Result<(), String> {
        // As the job reads it back.
        let data =
            json!({ "userId": ADA, "notice": row(RuleTargetKind::Team, "SRE").notice(true) });
        let told = ToldPerson::deserialize(&data).map_err(|error| error.to_string())?;
        let request = told
            .notice
            .request(told.user_id, "https://oneuptime.example.com/");
        assert_eq!((request.project_id, request.user_id), (PROJECT, ADA));
        assert_eq!(request.event_type, EVENT_ADDED);
        let link = format!(
            "https://oneuptime.example.com/dashboard/{PROJECT}/on-call-duty/policies/{POLICY}"
        );
        let email = &request.email_envelope;
        assert_eq!(
            email.subject,
            "You have been added to the on-call policy Payments for team SRE"
        );
        assert!(email.is_subject_literal);
        assert_eq!(
            email.template_type.as_deref(),
            Some("UserAddedToOnCallPolicy.hbs")
        );
        assert_eq!(
            serde_json::Value::Object(email.vars.clone()),
            json!({
                "onCallPolicyName": "Payments",
                "escalationRuleName": "First line",
                "escalationRuleOrder": "1",
                "reason": "You have been added to the on-call policy escalation rule because you are a member of the team SRE.",
                "onCallPolicyViewLink": link,
            })
        );
        let sentence = "You have been added to the on-call policy Payments for team SRE and escalation rule First line with order 1.";
        assert!(
            request.sms_message.contains(sentence),
            "{}",
            request.sms_message
        );
        assert!(
            request.call_message.contains(sentence),
            "{}",
            request.call_message
        );
        assert_eq!(request.push_title, "Added to On-Call Policy");
        assert_eq!(
            request.push_body,
            "You have been added to the on-call policy Payments."
        );
        let whatsapp = request.whatsapp.ok_or("no WhatsApp message")?;
        assert_eq!(
            whatsapp.preview_text,
            format!("You have been added to on-call policy Payments for team SRE. Review the on-call policy using {link} on the OneUptime dashboard for full guidelines.")
        );
        assert_eq!(request.about.on_call_duty_policy_id, Some(POLICY));
        assert_eq!(
            request.about.on_call_duty_policy_escalation_rule_id,
            Some(RULE)
        );
        assert_eq!(request.about.team_id, Some(TARGET));
        assert_eq!(request.about.on_call_duty_policy_schedule_id, None);
        Ok(())
    }

    #[test]
    fn each_change_of_a_rule_is_told_in_words_of_its_own() {
        let words = |kind, name: &str, pages_them| {
            let request = row(kind, name)
                .notice(pages_them)
                .request(ADA, "https://oneuptime.example.com");
            let reason = request.email_envelope.vars.get("reason").cloned();
            (
                request.event_type,
                request.email_envelope.subject,
                reason.unwrap_or_default(),
                request.push_body,
            )
        };
        let added = |subject: &str, reason: &str| {
            (
                EVENT_ADDED.to_string(),
                subject.to_string(),
                json!(reason),
                "You have been added to the on-call policy Payments.".to_string(),
            )
        };
        let removed = |subject: &str, reason: &str| {
            (
                EVENT_REMOVED.to_string(),
                subject.to_string(),
                json!(reason),
                "You have been removed from the on-call policy Payments.".to_string(),
            )
        };
        assert_eq!(
            words(RuleTargetKind::User, "", true),
            added(
                "You have been added to the on-call policy Payments",
                "You have been added to the on-call policy escalation rule."
            )
        );
        assert_eq!(
            words(RuleTargetKind::Schedule, "Nights", true),
            added(
                "You have been added to the on-call policy Payments for schedule Nights",
                "You are currently on roster for schedule Nights."
            )
        );
        assert_eq!(
            words(RuleTargetKind::User, "", false),
            removed(
                "You have been removed from the on-call policy Payments",
                "You have been removed from the on-call policy escalation rule."
            )
        );
        // A team without a name is called what Node calls it.
        assert_eq!(
            words(RuleTargetKind::Team, " ", false),
            removed(
                "You have been removed from the on-call policy Payments for team No name provided",
                "You have been removed from the on-call policy escalation rule for team No name provided."
            )
        );
        assert_eq!(
            words(RuleTargetKind::Schedule, "Nights", false),
            removed(
                "You have been removed from the on-call policy Payments for schedule Nights",
                "You have been removed from the on-call policy escalation rule for schedule Nights."
            )
        );
    }

    #[test]
    fn a_rule_without_a_name_is_called_so() {
        let nameless = RuleRow {
            rule_name: String::new(),
            rule_order: None,
            ..row(RuleTargetKind::User, "")
        };
        let notice = nameless.notice(false);
        assert_eq!(
            notice.details,
            " for escalation rule No name provided with order -."
        );
        assert_eq!(notice.context, "escalation rule No name provided");
    }
}
