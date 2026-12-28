//! What a person is told of an on-call policy that pages them from now on, or no longer does
//! (Node's `OnCallDutyPolicyEscalationRuleUserService`, `OnCallDutyPolicyEscalationRuleTeamService`
//! and `OnCallDutyPolicyEscalationRuleScheduleService`): when they, a team of theirs or a schedule
//! they are on call in is added to one of its escalation rules, or taken out of it.
//!
//! - Somebody whom the rule paged already, by name or through a team, is not told that it pages
//!   them; whoever is on call in a new schedule is not when the rule pages them in any way.
//! - Nobody is told that a policy no longer pages them while it still does, through another row of
//!   the rule or another of its rules (#20892). They are told after [`MAY_BE_A_MOVE_FOR`]: whoever
//!   was moved to another rule hears that this one pages them, and no more.
//! - A schedule whose next in rotation is paged tells nobody: that is the backup's turn.
//!
//! That people are to be told is written down with the row that is added or taken out
//! ([`RowAdded`], [`RowsRemoved`]). A job decides whom, once, and owes each of them a notice of
//! their own ([`ToldPerson`]), which tells them through their notification settings, on every
//! channel those turn on: whoever nothing reached is told by a later run, while it is still so.

use super::rule_reach::{
    paged_through_schedule, read_overrides, PathKind, RuleIds, RuleReach, RuleTargetKind,
};
use super::schedule_handoff::{
    db_err, handoff_rule_vars, policy_link, read_members, read_policies_still_paging, HandoffRule,
    RULE_WITHOUT_NAME,
};
use crate::pg::PgOnCallStore;
use crate::state::{DomainError, OnCallStore};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use ou_workers::catalog::{DomainExecutorRegistry, JobDomain};
use ou_workers::cron::HandlerError;
use ou_workers::executors::owner_notifications::build_whatsapp_payload;
use ou_workers::executors::support::{failed, ExecutorDeps};
use ou_workers::owed_notices::{register_notice, Notice, Telling};
use ou_workers::owner_words;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long somebody whom a policy pages no more is told nothing. Taking them off one of its rules
/// and putting them on another are two changes, and so are leaving a team and joining the next: once
/// the second is made, they are paged as before.
const MAY_BE_A_MOVE_FOR: Duration = Duration::from_secs(2 * 60);

/// The job that tells one person that a policy pages them from now on, or no longer does.
const TELL_ADDED_OR_REMOVED_JOB: &str = "OnCallDutyPolicy:TellAddedOrRemoved";
/// The job that decides whom a new row of an escalation rule is news to.
const TELL_WHOM_A_ROW_PAGES_JOB: &str = "OnCallDutyPolicy:TellWhomANewRowPages";
/// The job that decides whom a policy no longer pages without the rows that were taken out of its
/// rules.
const TELL_WHOM_ROWS_PAGED_JOB: &str = "OnCallDutyPolicy:TellWhomRemovedRowsPaged";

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

/// One person is to be told of a policy, which pages them from now on or no longer does.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToldPerson {
    user_id: Uuid,
    notice: PolicyNotice,
}

#[async_trait]
impl Notice for ToldPerson {
    const JOB: &'static str = TELL_ADDED_OR_REMOVED_JOB;
    const DOMAIN: JobDomain = JobDomain::OnCallDuty;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        if self.is_still_so(deps).await.map_err(failed)? {
            let request = self.notice.request(self.user_id, &deps.public_base_url());
            let service = UserNotificationService::from_executor_deps(deps);
            telling.tell_people(&service, vec![request], false).await;
        }
        Ok(())
    }
}

impl ToldPerson {
    /// Whether one of the rules pages them now, or nothing on the policy does any more. An archived
    /// policy pages nobody, and whoever has left the project is told nothing.
    async fn is_still_so(&self, deps: &ExecutorDeps) -> Result<bool, DomainError> {
        let notice = &self.notice;
        let (store, now) = (store_of(deps), Utc::now());
        if !notice.pages_them {
            let paging = read_policies_still_paging(
                &deps.pool,
                &store,
                notice.project_id,
                self.user_id,
                &[notice.policy_id],
                now,
            )
            .await?;
            let members = read_members(&deps.pool, notice.project_id, &[self.user_id])
                .await
                .map_err(db_err)?;
            return Ok(paging.is_empty() && members.contains(&self.user_id));
        }
        let is_in_service: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "OnCallDutyPolicy"
               WHERE "_id" = $1 AND NOT "isArchived" AND "deletedAt" IS NULL)"#,
        )
        .bind(notice.policy_id)
        .fetch_one(&deps.pool)
        .await
        .map_err(db_err)?;
        if !is_in_service {
            return Ok(false);
        }
        for rule in &notice.rules {
            let ids = RuleIds {
                project: notice.project_id,
                policy: notice.policy_id,
                rule: rule.id,
            };
            let reach = RuleReach::read(&deps.pool, &store, ids, true, now).await?;
            if reach.pages(self.user_id) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Owes each person of `notices` theirs, all of them or, when it fails, none. What is owed again
/// under the same `name` is told once.
pub(crate) async fn owe(
    pool: &PgPool,
    name: &str,
    notices: Vec<(Uuid, PolicyNotice)>,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    for (user_id, notice) in notices {
        let name = format!("{name}:{}:{user_id}", notice.policy_id);
        let waits = if notice.pages_them {
            Duration::ZERO
        } else {
            MAY_BE_A_MOVE_FOR
        };
        let owed = ToldPerson { user_id, notice }.owed(name).after(waits);
        owed.write_on(&mut transaction).await?;
    }
    transaction.commit().await
}

impl PolicyNotice {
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
            (
                owner_words::PUSH_TAG_VAR,
                format!("{event_type}-{}", self.policy_id),
            ),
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
            push_url: Some(link.clone()),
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

/// What reads who is on call in a schedule.
fn store_of(deps: &ExecutorDeps) -> PgOnCallStore {
    PgOnCallStore::for_server(
        deps.pool.clone(),
        deps.env.encryption_secret_or_default(),
        deps.env.previous_encryption_secret(),
        Arc::clone(&deps.milestones),
    )
}

/// Registers the jobs that tell people of the policies that page them.
pub(super) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<ToldPerson>(registry, deps);
    register_notice::<RowAdded>(registry, deps);
    register_notice::<RowsRemoved>(registry, deps);
}

/// A row was added to an escalation rule: whomever it pages, and the rule did not page before, is
/// to be told.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RowAdded {
    pub(crate) kind: RuleTargetKind,
    pub(crate) row_id: Uuid,
}

impl RowAdded {
    fn name(&self) -> String {
        format!("policy-row-added:{}", self.row_id)
    }

    /// The notice, which goes with the row.
    pub(crate) fn owed_once(&self) -> OwedNotice {
        self.owed(self.name())
    }
}

#[async_trait]
impl Notice for RowAdded {
    const JOB: &'static str = TELL_WHOM_A_ROW_PAGES_JOB;
    const DOMAIN: JobDomain = JobDomain::OnCallDuty;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        _telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let row = RuleRow::read(&deps.pool, self.kind, self.row_id).await;
        let Some(row) = row.map_err(failed)? else {
            return Ok(());
        };
        let people = read_added(&deps.pool, &store_of(deps), &row, Utc::now()).await;
        let people = people.map_err(failed)?.into_iter();
        let notices = people.map(|person| (person, row.notice(true))).collect();
        owe(&deps.pool, &self.name(), notices).await.map_err(failed)
    }
}

/// Rows were taken out of the escalation rules of a policy: whomever they paged, and nothing on the
/// policy pages any more, is to be told, once.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowsRemoved {
    /// As they were, all of one policy.
    rows: Vec<RuleRow>,
    /// What the policy still paged once they were gone. Whatever is taken out of it later is news to
    /// whomever that pages.
    left: Vec<Paged>,
}

impl RowsRemoved {
    /// The notices of `rows`, which are gone from their rules: one for each policy, with what of
    /// `left` is on it.
    fn of_each_policy(mut rows: Vec<RuleRow>, left: &[(Uuid, Paged)]) -> Vec<Self> {
        rows.sort_by_key(|row| (row.ids.policy, row.rule_order, row.id));
        rows.chunk_by(|one, other| one.ids.policy == other.ids.policy)
            .map(|rows| {
                let policy = rows.first().map(|row| row.ids.policy);
                let left = left.iter().filter(|(of, _)| Some(*of) == policy);
                Self {
                    rows: rows.to_vec(),
                    left: left.map(|(_, paged)| *paged).collect(),
                }
            })
            .collect()
    }

    /// By the first of the rows, which are taken out once.
    fn name(&self) -> String {
        let first = self.rows.first().map(|row| row.id).unwrap_or_default();
        format!("policy-rows-removed:{first}")
    }
}

#[async_trait]
impl Notice for RowsRemoved {
    const JOB: &'static str = TELL_WHOM_ROWS_PAGED_JOB;
    const DOMAIN: JobDomain = JobDomain::OnCallDuty;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        _telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let removed = read_removed(&deps.pool, &store_of(deps), self, Utc::now()).await;
        let notices = removed.map_err(failed)?;
        owe(&deps.pool, &self.name(), notices).await.map_err(failed)
    }
}

/// Rows that a delete takes out of their escalation rules. What is left on their policies is read in
/// the delete's transaction, where another delete of rows of theirs waits: whomever two rows page
/// that go at the same moment is told of the second, and nobody is told of one row twice.
#[derive(Debug)]
pub(crate) struct RowsBeingRemoved {
    kind: RuleTargetKind,
    rows: Vec<RuleRow>,
    /// Which of them are on their rules right before the delete. Another took out the others.
    there: Mutex<HashSet<Uuid>>,
}

impl RowsBeingRemoved {
    /// The `rows` of `kind` that a delete found.
    pub(crate) fn of(kind: RuleTargetKind, rows: Vec<RuleRow>) -> Self {
        Self {
            kind,
            rows,
            there: Mutex::default(),
        }
    }

    /// Which of the rows are on their rules now.
    async fn read_there(&self, connection: &mut PgConnection) -> Result<HashSet<Uuid>, DbError> {
        let rows: Vec<Uuid> = self.rows.iter().map(|row| row.id).collect();
        let there: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{}" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            self.kind.table()
        )))
        .bind(rows)
        .fetch_all(connection)
        .await
        .map_err(delete_error)?;
        Ok(there.into_iter().collect())
    }
}

fn delete_error(error: sqlx::Error) -> DbError {
    PostgresErrorTranslator::translate_sqlx(&error, Some("OnCallDutyPolicy"))
}

#[async_trait]
impl ReadsWithDelete for RowsBeingRemoved {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let policies: Vec<Uuid> = self.rows.iter().map(|row| row.ids.policy).collect();
        // Always in one order, so that no two deletes wait for each other in a circle.
        sqlx::query(
            r#"SELECT 1 FROM "OnCallDutyPolicy"
               WHERE "_id" = ANY($1) ORDER BY "_id" FOR NO KEY UPDATE"#,
        )
        .bind(policies)
        .execute(&mut *connection)
        .await
        .map_err(delete_error)?;
        let there = self.read_there(connection).await?;
        *self.there.lock() = there;
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let there = std::mem::take(&mut *self.there.lock());
        let still = self.read_there(&mut *connection).await?;
        let mut gone = self.rows.clone();
        gone.retain(|row| there.contains(&row.id) && !still.contains(&row.id));
        let policies: Vec<Uuid> = gone.iter().map(|row| row.ids.policy).collect();
        let left = read_left(&mut *connection, &policies)
            .await
            .map_err(delete_error)?;
        for removed in RowsRemoved::of_each_policy(gone, &left) {
            let owed = removed.owed(removed.name());
            owed.write_on(&mut *connection)
                .await
                .map_err(delete_error)?;
        }
        Ok(())
    }
}

/// What the escalation rules of `policies` page now, each with its policy.
async fn read_left(
    connection: &mut PgConnection,
    policies: &[Uuid],
) -> Result<Vec<(Uuid, Paged)>, sqlx::Error> {
    let mut left = Vec::new();
    for kind in [
        RuleTargetKind::User,
        RuleTargetKind::Team,
        RuleTargetKind::Schedule,
    ] {
        let (column, _) = kind.columns();
        let next = if kind == RuleTargetKind::Schedule {
            r#"COALESCE("pageNextInRotation", FALSE)"#
        } else {
            "FALSE"
        };
        let rows: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT DISTINCT "onCallDutyPolicyId", "{column}", {next} FROM "{}"
               WHERE "onCallDutyPolicyId" = ANY($1) AND "{column}" IS NOT NULL
                 AND "onCallDutyPolicyEscalationRuleId" IS NOT NULL AND "deletedAt" IS NULL"#,
            kind.table()
        )))
        .bind(policies)
        .fetch_all(&mut *connection)
        .await?;
        left.extend(rows.into_iter().map(|(policy, target, next_in_rotation)| {
            let paged = Paged {
                kind,
                target,
                next_in_rotation,
            };
            (policy, paged)
        }));
    }
    Ok(left)
}

/// What a row of an escalation rule pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Paged {
    kind: RuleTargetKind,
    /// The person, team or schedule.
    target: Uuid,
    /// Whether it is the next in a schedule's rotation, not whoever is on call.
    next_in_rotation: bool,
}

/// A row of an escalation rule's people, teams or schedules, with the names it is told of in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
    /// The row `id` of `kind`, while it is on its rule.
    async fn read(
        pool: &PgPool,
        kind: RuleTargetKind,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let (column, _) = kind.columns();
        let (names, order) = match kind {
            RuleTargetKind::User => (r#""User""#, "FALSE"),
            RuleTargetKind::Team => (r#""Team""#, "FALSE"),
            RuleTargetKind::Schedule => (
                r#""OnCallDutyPolicySchedule""#,
                r#"COALESCE(paged."pageNextInRotation", FALSE)"#,
            ),
        };
        let row = sqlx::query(AssertSqlSafe(format!(
            r#"SELECT paged."projectId", paged."onCallDutyPolicyId" AS "policyId",
                      rule."_id" AS "ruleId", policy."name" AS "policyName",
                      rule."name" AS "ruleName", rule."order" AS "ruleOrder",
                      target."_id" AS "target", target."name"::text AS "targetName",
                      {order} AS "pagesNextInRotation"
               FROM "{}" paged
               JOIN "OnCallDutyPolicy" policy
                 ON policy."_id" = paged."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
               JOIN "OnCallDutyPolicyEscalationRule" rule
                 ON rule."_id" = paged."onCallDutyPolicyEscalationRuleId" AND rule."deletedAt" IS NULL
               JOIN {names} target
                 ON target."_id" = paged."{column}" AND target."deletedAt" IS NULL
               WHERE paged."_id" = $1 AND paged."deletedAt" IS NULL"#,
            kind.table()
        )))
        .bind(id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let name = |column: &str| -> Result<String, sqlx::Error> {
            let name: Option<String> = row.try_get(column)?;
            Ok(name.unwrap_or_default())
        };
        Ok(Some(Self {
            id,
            kind,
            ids: RuleIds {
                project: row.try_get("projectId")?,
                policy: row.try_get("policyId")?,
                rule: row.try_get("ruleId")?,
            },
            policy_name: name("policyName")?,
            rule_name: name("ruleName")?,
            rule_order: row.try_get("ruleOrder")?,
            target: row.try_get("target")?,
            target_name: name("targetName")?,
            pages_next_in_rotation: row.try_get("pagesNextInRotation")?,
        }))
    }

    fn paged(&self) -> Paged {
        Paged {
            kind: self.kind,
            target: self.target,
            next_in_rotation: self.pages_next_in_rotation,
        }
    }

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

/// Whom the new `row` pages at `now`, and its rule did not page before.
async fn read_added(
    pool: &PgPool,
    store: &dyn OnCallStore,
    row: &RuleRow,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, DomainError> {
    if row.pages_next_in_rotation {
        return Ok(Vec::new());
    }
    let is_schedule = row.kind == RuleTargetKind::Schedule;
    let reach = RuleReach::read(pool, store, row.ids, is_schedule, now).await?;
    let counts = |kind: PathKind| is_schedule || kind.lasts();
    let mut people = reach.people_of(row.id);
    people.retain(|person| !reach.paged_before(*person, row.id, counts));
    Ok(people)
}

/// The members of the project whom the rows of `removed` would page at `now`, each once with what
/// they are told, unless something that was left on the policy pages them too.
async fn read_removed(
    pool: &PgPool,
    store: &dyn OnCallStore,
    removed: &RowsRemoved,
    now: DateTime<Utc>,
) -> Result<Vec<(Uuid, PolicyNotice)>, DomainError> {
    let Some(of) = removed.rows.first().map(|row| row.ids) else {
        return Ok(Vec::new());
    };
    let mut paged_or_told: HashSet<Uuid> = HashSet::new();
    for paged in &removed.left {
        paged_or_told.extend(read_paged_by(pool, store, of, *paged, now).await?);
    }
    let mut notices = Vec::new();
    for row in &removed.rows {
        if row.pages_next_in_rotation {
            continue;
        }
        for person in read_paged_by(pool, store, of, row.paged(), now).await? {
            if paged_or_told.insert(person) {
                notices.push((person, row.notice(false)));
            }
        }
    }
    let people: Vec<Uuid> = notices.iter().map(|(person, _)| *person).collect();
    let members = read_members(pool, of.project, &people)
        .await
        .map_err(db_err)?;
    notices.retain(|(person, _)| members.contains(person));
    Ok(notices)
}

/// Whom `paged`, which is on a rule of the policy that `of` is one of, or gone from it, would page
/// at `now`.
async fn read_paged_by(
    pool: &PgPool,
    store: &dyn OnCallStore,
    of: RuleIds,
    paged: Paged,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, DomainError> {
    Ok(match paged.kind {
        RuleTargetKind::User => vec![paged.target],
        RuleTargetKind::Team => sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" IS NOT NULL
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(of.project)
        .bind(paged.target)
        .fetch_all(pool)
        .await
        .map_err(db_err)?,
        RuleTargetKind::Schedule => {
            let (schedule, next) = (paged.target, paged.next_in_rotation);
            let overrides = read_overrides(store, of.project).await?;
            paged_through_schedule(store, &overrides, of.policy, schedule, next, now)
                .await?
                .into_iter()
                .collect()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Paged, RowsRemoved, RuleIds, RuleRow, RuleTargetKind, ToldPerson, EVENT_ADDED,
        EVENT_REMOVED,
    };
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
    fn a_delete_owes_a_notice_for_each_policy_it_takes_rows_out_of() {
        let removed = |id: u128, policy: u128, order: i32| RuleRow {
            id: Uuid::from_u128(id),
            ids: RuleIds {
                project: PROJECT,
                policy: Uuid::from_u128(policy),
                rule: Uuid::from_u128(id + 100),
            },
            rule_order: Some(order),
            ..row(RuleTargetKind::User, "")
        };
        let rows = vec![removed(21, 32, 2), removed(22, 31, 1), removed(23, 32, 1)];
        let ada = Paged {
            kind: RuleTargetKind::User,
            target: ADA,
            next_in_rotation: false,
        };
        let notices = RowsRemoved::of_each_policy(rows, &[(Uuid::from_u128(32), ada)]);
        let owed: Vec<(String, usize, Vec<Paged>)> = notices
            .into_iter()
            .map(|notice| (notice.name(), notice.rows.len(), notice.left))
            .collect();
        let name = |id| format!("policy-rows-removed:{}", Uuid::from_u128(id));
        // Called by the first of its rules.
        assert_eq!(owed, [(name(22), 1, Vec::new()), (name(23), 2, vec![ada])]);
        assert!(RowsRemoved::of_each_policy(Vec::new(), &[]).is_empty());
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
                // In a browser, that of another policy is shown beside it.
                "pushTag": format!("{EVENT_ADDED}-{POLICY}"),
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
        assert_eq!(request.push_url.as_ref(), Some(&link));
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
