//! Who a schedule's hand-off tells, and in what words: Node's
//! `OnCallDutyPolicyScheduleService.sendNotificationToUserOnScheduleHandoff`, with the
//! policies it speaks for (`OnCallHandoffPolicies`) and who it may tell
//! (`EscalationRuleReach.readHandoff`).
//!
//! A roster change - a hand-off, an override starting or ending, a layer edited - tells
//! whoever is no longer on call, whoever is on call now and whoever is next, once for each
//! policy whose escalation rules page whoever is on call in the schedule. Each person is
//! told through their own notification settings, under Node's event names ("When user is
//! on-call roster" and the others), on every channel those settings turn on: email, text,
//! call, push, WhatsApp and the chat channels.
//!
//! - An archived policy pages nobody: nobody is told that they are on call for it.
//! - A rule that pages the next person in the rotation does not page whoever is on call: the
//!   hand-off tells nobody for it.
//! - Only a member of the project is told: nothing pages someone only invited, or who has left.
//! - "You are no longer on-call" is said for a policy only when nothing on it pages them any
//!   more: not while one of its rules names them, one of its teams has them, or another of
//!   its schedules has them on call (or next in a rotation it pages that way).
//! - A turn of active hours is told once: not "You are now on-call" again when the person
//!   resumes their own turn after its hours closed, and not "You are no longer on-call" while
//!   they are only between two windows of it.
//!
//! Each policy's feed and channels are then told once ([`handoff_posts`]).

use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::policy_runs::chat_people::PolicyChannels;
use crate::policy_runs::handoff_posts::{self, gap_after_off_hours, Handoff};
use crate::policy_runs::rule_reach::{paged_through_schedule, read_overrides};
use crate::policy_runs::shift_reminders::schedule_link;
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::{build_whatsapp_template_message, WhatsAppTemplateId};
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_workers::owner_words::{PUSH_REQUIRE_INTERACTION_VAR, PUSH_TAG_VAR};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// The notification setting a person is told under when they are on call now
/// (`NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER`).
pub const EVENT_ON_CALL_ROSTER: &str = "When user is on-call roster";
/// The notification setting a person is told under when they are next on call
/// (`SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER`).
pub const EVENT_NEXT_ON_CALL_ROSTER: &str = "When user is next on-call roster";
/// The notification setting a person is told under when their shift ended
/// (`SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER`).
pub const EVENT_NO_LONGER_ON_CALL_ROSTER: &str = "When user is no longer active on on-call roster";

/// What a rule with no name is called, as the emails always said.
pub const RULE_WITHOUT_NAME: &str = "No name provided";
/// What a rule with no order is called.
pub const RULE_WITHOUT_ORDER: &str = "-";

/// An escalation rule of a policy that pages whoever is on call in the schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRule {
    /// The rule.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its place in the policy, when it has one.
    pub order: Option<i32>,
}

/// A policy that pages the schedule, with every rule of it that does (Node's
/// `OnCallHandoffPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffPolicy {
    /// The project of the policy and the schedule.
    pub project_id: Uuid,
    /// The policy.
    pub policy_id: Uuid,
    /// Its name.
    pub policy_name: String,
    /// The schedule's name.
    pub schedule_name: String,
    /// The zone the schedule's hand-offs are set in.
    pub schedule_timezone: Option<String>,
    /// In the policy's order, each rule once. Never empty.
    pub rules: Vec<HandoffRule>,
}

impl HandoffPolicy {
    /// The change of `schedule_id`'s roster from `previous` to `new`, as the policy's feed and
    /// channels are told of it. Only the people `is_member` says so of are paged.
    pub(super) fn handoff(
        &self,
        schedule_id: Uuid,
        previous: &StoredRoster,
        new: &StoredRoster,
        is_member: impl Fn(Uuid) -> bool,
    ) -> Handoff {
        Handoff {
            project_id: self.project_id,
            policy_id: self.policy_id,
            policy_name: self.policy_name.clone(),
            schedule_id,
            schedule_name: self.schedule_name.clone(),
            schedule_timezone: self.schedule_timezone.clone(),
            previous_user_id: previous.current_user_id,
            previous_next_user_id: previous.next_user_id,
            was_covered_after_off_hours: previous.off_hours_until.is_some()
                && gap_after_off_hours(previous.off_hours_until, previous.next_start_at).is_none(),
            current_user_id: new.current_user_id,
            handoff_at: new.handoff_at,
            next_user_id: new.next_user_id,
            next_starts_at: new.next_start_at.or(new.handoff_at),
            is_current_member: new.current_user_id.is_none_or(&is_member),
            is_next_member: new.next_user_id.is_none_or(&is_member),
            off_hours_until: new.off_hours_until,
            just_joined: None,
        }
    }
}

/// The policies that page whoever is on call in `schedule_id`, each with the rules that do.
pub(super) async fn read_handoff_policies(
    pool: &PgPool,
    schedule_id: Uuid,
) -> Result<Vec<HandoffPolicy>, sqlx::Error> {
    let attachments = read_attachments(pool, schedule_id).await?;
    Ok(group_handoff_policies(&attachments))
}

/// A row that attaches the schedule to an escalation rule, with what it names: each `None`
/// when it is missing (deleted), and the policy when it is archived too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffAttachment {
    /// The row's project.
    pub project_id: Uuid,
    /// Whether the row pages the next person in the rotation, not whoever is on call.
    pub page_next_in_rotation: bool,
    /// Its policy: id and name.
    pub policy: Option<(Uuid, String)>,
    /// Its escalation rule.
    pub rule: Option<HandoffRule>,
    /// Its schedule: name and time zone.
    pub schedule: Option<(String, Option<String>)>,
}

/// The policies a hand-off tells people about, from the rows that attach the schedule to
/// escalation rules (Node's `OnCallHandoffPolicies.group`): one for each policy, in the
/// order the rows name them first, each with its rules once, in their order. A row that
/// pages the next person in the rotation, or that misses its policy, rule or schedule, is
/// left out.
pub fn group_handoff_policies(attachments: &[HandoffAttachment]) -> Vec<HandoffPolicy> {
    let mut policies: Vec<HandoffPolicy> = Vec::new();
    for attachment in attachments {
        if attachment.page_next_in_rotation {
            continue;
        }
        let (Some((policy_id, policy_name)), Some(rule), Some((schedule_name, timezone))) = (
            attachment.policy.as_ref(),
            attachment.rule.as_ref(),
            attachment.schedule.as_ref(),
        ) else {
            continue;
        };
        let index = match policies.iter().position(|p| p.policy_id == *policy_id) {
            Some(index) => index,
            None => {
                policies.push(HandoffPolicy {
                    project_id: attachment.project_id,
                    policy_id: *policy_id,
                    policy_name: policy_name.clone(),
                    schedule_name: schedule_name.clone(),
                    schedule_timezone: timezone.clone(),
                    rules: Vec::new(),
                });
                policies.len() - 1
            }
        };
        let Some(entry) = policies.get_mut(index) else {
            continue;
        };
        // The same rule attached twice is still one rule.
        if entry.rules.iter().any(|kept| kept.id == rule.id) {
            continue;
        }
        entry.rules.push(rule.clone());
    }
    for policy in &mut policies {
        policy.rules = rules_in_order(std::mem::take(&mut policy.rules));
    }
    policies
}

/// Lowest order first; a rule with no order after the rest, as it came (Node's
/// `OnCallHandoffPolicies.inOrder`).
pub fn rules_in_order(mut rules: Vec<HandoffRule>) -> Vec<HandoffRule> {
    // A stable sort keeps rules of the same order as they came.
    rules.sort_by_key(|rule| rule.order.map_or((1, 0), |order| (0, order)));
    rules
}

/// Names joined as a sentence lists them: "A", "A and B", "A, B and C" (Node's
/// `joinOnCallPassOnNames`), each trimmed, empty ones left out.
pub fn join_names(names: &[String]) -> String {
    let kept: Vec<&str> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    match kept.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// What the hand-off emails say of a policy's rules (Node's `OnCallHandoffPolicies.getRuleVars`):
/// their names and orders, "First line and Escalate", "1 and 2", and, for more than one,
/// `hasSeveralEscalationRules`, which titles the rows "Escalation Rules" and "Escalation Orders".
pub fn handoff_rule_vars(rules: &[HandoffRule]) -> Vec<(&'static str, String)> {
    let names: Vec<String> = rules
        .iter()
        .map(|rule| {
            let name = rule.name.trim();
            if name.is_empty() {
                RULE_WITHOUT_NAME.to_string()
            } else {
                name.to_string()
            }
        })
        .collect();
    let orders: Vec<String> = rules
        .iter()
        .map(|rule| {
            rule.order
                .map_or_else(|| RULE_WITHOUT_ORDER.to_string(), |order| order.to_string())
        })
        .collect();
    let mut vars = vec![
        ("escalationRuleName", join_names(&names)),
        ("escalationRuleOrder", join_names(&orders)),
    ];
    if rules.len() > 1 {
        vars.push(("hasSeveralEscalationRules", "true".to_string()));
    }
    vars
}

/// A schedule's roster as it stores it (`OnCallDutyPolicySchedule`'s roster columns).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredRoster {
    /// Who is on call now.
    pub current_user_id: Option<Uuid>,
    /// When they hand off.
    pub handoff_at: Option<DateTime<Utc>>,
    /// Who is next.
    pub next_user_id: Option<Uuid>,
    /// When the next shift hands off.
    pub next_handoff_at: Option<DateTime<Utc>>,
    /// When the shift on call started.
    pub start_at: Option<DateTime<Utc>>,
    /// When the next shift starts.
    pub next_start_at: Option<DateTime<Utc>>,
    /// The turn the roster is in.
    pub turn_key: Option<String>,
    /// Nobody on call in the schedule's off hours, until then.
    pub off_hours_until: Option<DateTime<Utc>>,
}

/// Whether two roster moments are the same (none and none are), to the millisecond as Node
/// compares them (`isSameRosterTime`).
fn is_same_moment(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.timestamp_millis() == b.timestamp_millis(),
        (None, None) => true,
        _ => false,
    }
}

impl StoredRoster {
    /// Whether `other` is the same roster - the same people, the same times, the same turn
    /// (Node's `isSameRoster`): then nobody is told, and nothing is written.
    pub fn is_same(&self, other: &StoredRoster) -> bool {
        self.columns_unlike(other).is_empty()
    }

    /// The columns of `OnCallDutyPolicySchedule` in which `other` is another roster.
    pub(super) fn columns_unlike(&self, other: &StoredRoster) -> Vec<&'static str> {
        [
            (
                "currentUserIdOnRoster",
                self.current_user_id == other.current_user_id,
            ),
            (
                "rosterHandoffAt",
                is_same_moment(self.handoff_at, other.handoff_at),
            ),
            (
                "nextUserIdOnRoster",
                self.next_user_id == other.next_user_id,
            ),
            (
                "rosterNextHandoffAt",
                is_same_moment(self.next_handoff_at, other.next_handoff_at),
            ),
            (
                "rosterStartAt",
                is_same_moment(self.start_at, other.start_at),
            ),
            (
                "rosterNextStartAt",
                is_same_moment(self.next_start_at, other.next_start_at),
            ),
            (
                "rosterTurnKey",
                self.turn_key.as_deref().filter(|key| !key.is_empty())
                    == other.turn_key.as_deref().filter(|key| !key.is_empty()),
            ),
            (
                "rosterOffHoursUntil",
                is_same_moment(self.off_hours_until, other.off_hours_until),
            ),
        ]
        .into_iter()
        .filter(|(_, is_same)| !is_same)
        .map(|(column, _)| column)
        .collect()
    }
}

/// The turn of active hours the roster moved in (Node's `OnCallHandoffTurn`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandoffTurn {
    /// The person on call now resumes their own turn after its active hours closed.
    pub is_resuming: bool,
    /// The person who was on call is only between two windows of their turn.
    pub is_pausing: bool,
    /// When the turn of the shift on call now ends, when more windows of it follow.
    pub current_turn_ends_at: Option<DateTime<Utc>>,
    /// When the turn of the next shift ends, when more windows of it follow.
    pub next_turn_ends_at: Option<DateTime<Utc>>,
}

/// Who a hand-off may tell (Node's `HandoffReach`).
#[derive(Debug, Clone, Default)]
struct HandoffReach {
    /// The members of the project among the hand-off's people; `None` when they could not
    /// be read, and then everyone counts as a member, as Node tells them.
    members: Option<HashSet<Uuid>>,
    /// The policies that still page whoever's shift ended.
    still_paging: HashSet<Uuid>,
}

impl HandoffReach {
    fn is_member(&self, user_id: Uuid) -> bool {
        self.members
            .as_ref()
            .is_none_or(|members| members.contains(&user_id))
    }

    fn is_still_paged_by(&self, policy_id: Uuid) -> bool {
        self.still_paging.contains(&policy_id)
    }
}

/// Where the server is reached, `https://host`: what the links of the messages about on-call
/// begin with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerUrl(String);

impl ServerUrl {
    /// The server at `url`: its own address, or that of its Dashboard.
    pub fn new(url: &str) -> Self {
        let url = url.trim_end_matches('/');
        Self(url.strip_suffix("/dashboard").unwrap_or(url).to_string())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&DashboardUrl> for ServerUrl {
    fn from(dashboard: &DashboardUrl) -> Self {
        Self::new(dashboard.as_str())
    }
}

/// What a hand-off reads and writes through.
#[derive(Clone, Copy)]
pub struct HandoffDeps<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The on-call store, for the layers of the schedules a policy pages.
    pub oncall_store: &'a dyn OnCallStore,
    /// How a person is told, through their notification settings.
    pub notifications: &'a UserNotificationService,
    /// The server's address (`https://host`), for the links the messages carry.
    pub public_base_url: &'a str,
    /// The locks that keep two refreshes of one schedule apart (Node's `Semaphore`).
    pub locks: &'a Semaphore,
    /// The policies' feeds and channels.
    pub channels: &'a PolicyChannels,
    /// What keeps the Slack user groups and Microsoft Teams tags that follow a schedule in
    /// step: the server's, which puts whoever comes on call in them at once (Node's
    /// `requestSyncForSchedules`). Without it they are left due for their own job's next round.
    pub user_groups: Option<&'a Arc<WorkspaceUserGroupSync>>,
}

impl std::fmt::Debug for HandoffDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandoffDeps")
            .field("public_base_url", &self.public_base_url)
            .field("user_groups", &self.user_groups.is_some())
            .finish_non_exhaustive()
    }
}

/// The address of `policy_id` on the Dashboard (Node's `getOnCallDutyPolicyLinkInDashboard`).
pub fn policy_link(public_base_url: &str, project_id: Uuid, policy_id: Uuid) -> String {
    format!(
        "{}/dashboard/{project_id}/on-call-duty/policies/{policy_id}",
        public_base_url.trim_end_matches('/')
    )
}

/// The "Get Cover" link for an upcoming shift (Node's `OnCallCalendarFeedUtil.getCoverShiftUrl`):
/// User Overrides, with Add User Override filled with the shift's start and end. Empty when
/// either is missing or the shift ends before it starts.
pub fn cover_shift_link(
    public_base_url: &str,
    project_id: Uuid,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
) -> String {
    let (Some(starts_at), Some(ends_at)) = (starts_at, ends_at) else {
        return String::new();
    };
    if ends_at <= starts_at {
        return String::new();
    }
    // `encodeURIComponent(date.toISOString())`.
    let encode = |at: DateTime<Utc>| {
        at.to_rfc3339_opts(SecondsFormat::Millis, true)
            .replace(':', "%3A")
    };
    format!(
        "{}/dashboard/{project_id}/on-call-duty/user-overrides?coverStartsAt={}&coverEndsAt={}",
        public_base_url.trim_end_matches('/'),
        encode(starts_at),
        encode(ends_at)
    )
}

/// The rows that attach `schedule_id` to escalation rules, with their policy, rule and
/// schedule, each `None` when deleted, and the policy when archived.
async fn read_attachments(
    pool: &PgPool,
    schedule_id: Uuid,
) -> Result<Vec<HandoffAttachment>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT ers."projectId",
                  COALESCE(ers."pageNextInRotation", FALSE) AS "pageNextInRotation",
                  p."_id" AS "policyId", p."name" AS "policyName",
                  r."_id" AS "ruleId", r."name" AS "ruleName", r."order" AS "ruleOrder",
                  s."_id" AS "scheduleId", s."name" AS "scheduleName",
                  s."timezone" AS "scheduleTimezone"
           FROM "OnCallDutyPolicyEscalationRuleSchedule" ers
           LEFT JOIN "OnCallDutyPolicy" p
             ON p."_id" = ers."onCallDutyPolicyId" AND p."deletedAt" IS NULL
            AND NOT p."isArchived"
           LEFT JOIN "OnCallDutyPolicyEscalationRule" r
             ON r."_id" = ers."onCallDutyPolicyEscalationRuleId" AND r."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicySchedule" s
             ON s."_id" = ers."onCallDutyPolicyScheduleId" AND s."deletedAt" IS NULL
           WHERE ers."onCallDutyPolicyScheduleId" = $1 AND ers."deletedAt" IS NULL
           ORDER BY ers."createdAt" DESC, ers."_id" ASC"#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await?;
    let mut attachments = Vec::with_capacity(rows.len());
    for row in rows {
        let policy_id: Option<Uuid> = row.try_get("policyId")?;
        let rule_id: Option<Uuid> = row.try_get("ruleId")?;
        let schedule: Option<Uuid> = row.try_get("scheduleId")?;
        attachments.push(HandoffAttachment {
            project_id: row.try_get("projectId")?,
            page_next_in_rotation: row.try_get("pageNextInRotation")?,
            policy: policy_id.map(|id| {
                (
                    id,
                    row.try_get::<Option<String>, _>("policyName")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
            }),
            rule: rule_id.map(|id| HandoffRule {
                id,
                name: row
                    .try_get::<Option<String>, _>("ruleName")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                order: row.try_get::<Option<i32>, _>("ruleOrder").ok().flatten(),
            }),
            schedule: schedule.map(|_| {
                (
                    row.try_get::<Option<String>, _>("scheduleName")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    row.try_get::<Option<String>, _>("scheduleTimezone")
                        .ok()
                        .flatten()
                        .filter(|zone| !zone.trim().is_empty()),
                )
            }),
        });
    }
    Ok(attachments)
}

/// Which of `user_ids` are members of `project_id` now: they accepted an invitation to one
/// of its teams (Node's `ProjectMembership.getMemberUserIds`).
pub(crate) async fn read_members(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let members: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    Ok(members.into_iter().collect())
}

/// The policies among `policy_ids` that still page `user_id` (Node's
/// `EscalationRuleReach.readPolicyPathsOfPerson`): one of their rules names them, one of
/// their teams has them, or one of their schedules has them on call now - or next in its
/// rotation, for a rule that pages that way.
pub(crate) async fn read_policies_still_paging(
    pool: &PgPool,
    store: &dyn OnCallStore,
    project_id: Uuid,
    user_id: Uuid,
    policy_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<HashSet<Uuid>, DomainError> {
    let mut paging: HashSet<Uuid> = HashSet::new();
    if policy_ids.is_empty() {
        return Ok(paging);
    }
    let named: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "onCallDutyPolicyId" FROM "OnCallDutyPolicyEscalationRuleUser"
           WHERE "projectId" = $1 AND "userId" = $2
             AND "onCallDutyPolicyId" = ANY($3::uuid[])
             AND "onCallDutyPolicyEscalationRuleId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(policy_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    paging.extend(named);
    let by_team: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT ert."onCallDutyPolicyId"
           FROM "OnCallDutyPolicyEscalationRuleTeam" ert
           JOIN "TeamMember" tm
             ON tm."teamId" = ert."teamId" AND tm."projectId" = $1 AND tm."userId" = $2
            AND tm."hasAcceptedInvitation" = TRUE AND tm."deletedAt" IS NULL
           WHERE ert."projectId" = $1
             AND ert."onCallDutyPolicyId" = ANY($3::uuid[])
             AND ert."onCallDutyPolicyEscalationRuleId" IS NOT NULL
             AND ert."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(policy_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    paging.extend(by_team);

    // A policy a row names them on pages them, whatever its schedules say.
    let unsettled: Vec<Uuid> = policy_ids
        .iter()
        .copied()
        .filter(|policy_id| !paging.contains(policy_id))
        .collect();
    if unsettled.is_empty() {
        return Ok(paging);
    }
    let schedule_rows: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT "onCallDutyPolicyId", "onCallDutyPolicyScheduleId",
                  COALESCE("pageNextInRotation", FALSE)
           FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "projectId" = $1 AND "onCallDutyPolicyId" = ANY($2::uuid[])
             AND "onCallDutyPolicyScheduleId" IS NOT NULL
             AND "onCallDutyPolicyEscalationRuleId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&unsettled)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    if schedule_rows.is_empty() {
        return Ok(paging);
    }
    let overrides = read_overrides(store, project_id).await?;
    for (policy_id, schedule_id, next_in_rotation) in schedule_rows {
        if paging.contains(&policy_id) {
            continue;
        }
        let paged = paged_through_schedule(
            store,
            &overrides,
            policy_id,
            schedule_id,
            next_in_rotation,
            now,
        );
        if paged.await? == Some(user_id) {
            paging.insert(policy_id);
        }
    }
    Ok(paging)
}

/// Who a hand-off may tell (Node's `EscalationRuleReach.readHandoff`): one read of who is a
/// member, for everyone it names; the policies are read for whoever's shift ended, only when
/// they are a member. A read that fails tells as before, and is logged.
async fn read_handoff_reach(
    deps: &HandoffDeps<'_>,
    project_id: Uuid,
    policy_ids: &[Uuid],
    ended_user_id: Option<Uuid>,
    user_ids: &[Option<Uuid>],
    now: DateTime<Utc>,
) -> HandoffReach {
    let mut people: Vec<Uuid> = Vec::new();
    for user_id in user_ids.iter().flatten() {
        if !people.contains(user_id) {
            people.push(*user_id);
        }
    }
    let mut reach = HandoffReach::default();
    if !people.is_empty() {
        match read_members(deps.pool, project_id, &people).await {
            Ok(members) => reach.members = Some(members),
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    error = %err,
                    "Could not read who a schedule's hand-off may tell; everyone it names is told as before."
                );
            }
        }
    }
    if let Some(ended) = ended_user_id {
        if reach.is_member(ended) && !policy_ids.is_empty() {
            let paging = read_policies_still_paging(
                deps.pool,
                deps.oncall_store,
                project_id,
                ended,
                policy_ids,
                now,
            );
            match paging.await {
                Ok(paging) => reach.still_paging = paging,
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        user_id = %ended,
                        error = %err,
                        "Could not read whether the on-call policies of a schedule still page the person whose shift ended; they are told as before."
                    );
                }
            }
        }
    }
    reach
}

/// A person's zone and clock, read together (Node's `UserService.getTimeReaderForUser`).
#[derive(Debug, Clone, Default)]
struct TimeReader {
    timezone: Option<String>,
    clock_format: Option<String>,
}

async fn read_time_reader(pool: &PgPool, user_id: Uuid) -> Result<TimeReader, DomainError> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "timezone", "clockFormat" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row
        .map(|(timezone, clock_format)| TimeReader {
            timezone: timezone.filter(|zone| !zone.trim().is_empty()),
            clock_format,
        })
        .unwrap_or_default())
}

impl TimeReader {
    /// `at` in the person's zone - GMT for somebody who chose none - on their clock
    /// (`getDateAsFormattedHTMLInMultipleTimezones`).
    fn date(&self, at: Option<DateTime<Utc>>) -> String {
        let Some(at) = at else {
            return String::new();
        };
        let zone = self.timezone.as_deref().unwrap_or("GMT");
        dates_in_timezones(
            at,
            &[zone],
            prefers_twelve_hour(self.clock_format.as_deref()),
        )
        .join("<br/>")
    }
}

/// Which of the three things a hand-off tells somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandoffNotice {
    /// Their shift ended.
    Ended,
    /// They are on call now.
    Started,
    /// They are next.
    Next,
}

/// What a notice says of one shift: when it starts and ends, when its turn ends, and the
/// link to get it covered.
struct NoticeShift {
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    turn_ends_at: Option<DateTime<Utc>>,
    cover_link: String,
}

/// Everything one person is told for one policy, on each channel, in Node's words.
fn handoff_request(
    notice: HandoffNotice,
    policy: &HandoffPolicy,
    schedule_id: Uuid,
    user_id: Uuid,
    reader: &TimeReader,
    shift: &NoticeShift,
    public_base_url: &str,
) -> SendUserNotificationRequest {
    let policy_name = policy.policy_name.as_str();
    let schedule_name = policy.schedule_name.as_str();
    let (event_type, template, subject, reason, sentence, push_title, push_body, whatsapp_id) =
        match notice {
            HandoffNotice::Ended => (
                EVENT_NO_LONGER_ON_CALL_ROSTER,
                "UserNoLongerActiveOnOnCallRoster.hbs",
                format!("You are no longer on-call for {policy_name}"),
                format!("Your on-call roster on schedule {schedule_name} just ended."),
                format!(
                    "You are no longer on-call for {policy_name} because your on-call roster on schedule {schedule_name} just ended."
                ),
                "On-Call Shift Ended",
                format!(
                    "You are no longer on-call for {policy_name} as your roster on schedule {schedule_name} has ended."
                ),
                WhatsAppTemplateId::OnCallUserNoLongerActiveNotification,
            ),
            HandoffNotice::Started => (
                EVENT_ON_CALL_ROSTER,
                "UserCurrentlyOnOnCallRoster.hbs",
                format!("You are now on-call for {policy_name}"),
                format!(
                    "You are now on-call for the policy {policy_name} because your on-call roster on schedule {schedule_name}"
                ),
                format!(
                    "You are now on-call for {policy_name} because you are now on the roster for schedule {schedule_name}."
                ),
                "On-Call Shift Started",
                format!("You are now on-call for {policy_name} on schedule {schedule_name}."),
                WhatsAppTemplateId::OnCallUserIsOnRosterNotification,
            ),
            HandoffNotice::Next => (
                EVENT_NEXT_ON_CALL_ROSTER,
                "UserNextOnOnCallRoster.hbs",
                format!("You are next on-call for {policy_name}"),
                format!(
                    "You are next on-call for the policy {policy_name} because your on-call roster on schedule {schedule_name} will start when the next handoff happens."
                ),
                format!(
                    "You are next on-call for {policy_name} because your on-call roster on schedule {schedule_name} will start when the next handoff happens."
                ),
                "Next On-Call Shift",
                format!("You are next on-call for {policy_name} on schedule {schedule_name}."),
                WhatsAppTemplateId::OnCallUserIsNextNotification,
            ),
        };

    let mut vars = Map::new();
    let mut set = |name: &str, value: String| {
        vars.insert(name.to_string(), Value::String(value));
    };
    set(
        "onCallPolicyName",
        if policy_name.is_empty() {
            RULE_WITHOUT_NAME.to_string()
        } else {
            policy_name.to_string()
        },
    );
    for (name, value) in handoff_rule_vars(&policy.rules) {
        set(name, value);
    }
    set("reason", reason);
    set("rosterStartsAt", reader.date(shift.starts_at));
    set("rosterEndsAt", reader.date(shift.ends_at));
    if shift.turn_ends_at.is_some() && notice != HandoffNotice::Ended {
        set("rosterTurnEndsAt", reader.date(shift.turn_ends_at));
    }
    set(
        "onCallPolicyViewLink",
        policy_link(public_base_url, policy.project_id, policy.policy_id),
    );
    if notice == HandoffNotice::Next && !shift.cover_link.is_empty() {
        set("getCoverLink", shift.cover_link.clone());
    }
    // A schedule on several policies is told of once for each.
    set(
        PUSH_TAG_VAR,
        format!("{event_type}-{schedule_id}-{}", policy.policy_id),
    );
    // A browser keeps it on the screen until whoever is on call now has seen it.
    if notice == HandoffNotice::Started {
        vars.insert(PUSH_REQUIRE_INTERACTION_VAR.to_string(), Value::Bool(true));
    }

    let schedule_url = schedule_link(public_base_url, policy.project_id, schedule_id);
    let whatsapp = build_whatsapp_template_message(
        whatsapp_id,
        [
            ("on_call_policy_name", policy_name.to_string()),
            ("schedule_name", schedule_name.to_string()),
            ("schedule_link", schedule_url.clone()),
        ],
    );

    SendUserNotificationRequest {
        project_id: policy.project_id,
        user_id,
        event_type: event_type.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            // A policy's name is a person's text: never read as template syntax.
            is_subject_literal: true,
            template_type: Some(template.to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: build_notification_sms(&sentence),
        call_message: format!(
            "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye."
        ),
        push_title: push_title.to_string(),
        push_body,
        push_url: Some(schedule_url),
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
            project_id: Some(policy.project_id),
            user_id: Some(user_id),
            on_call_duty_policy_id: Some(policy.policy_id),
            // The rule a person's messages are logged against: the policy's first that
            // pages the schedule. The emails name every one of them.
            on_call_duty_policy_escalation_rule_id: policy.rules.first().map(|rule| rule.id),
            on_call_duty_policy_schedule_id: Some(schedule_id),
            ..NotificationAbout::default()
        },
    }
}

/// Tells `user_id` one notice for `policy`, through their notification settings, and waits for no
/// provider: neither the next schedule nor whoever saved this one does.
async fn tell(
    deps: &HandoffDeps<'_>,
    notice: HandoffNotice,
    policy: &HandoffPolicy,
    schedule_id: Uuid,
    user_id: Uuid,
    shift: NoticeShift,
) -> Result<(), DomainError> {
    let reader = read_time_reader(deps.pool, user_id).await?;
    let base = deps.public_base_url;
    let request = handoff_request(notice, policy, schedule_id, user_id, &reader, &shift, base);
    deps.notifications
        .start_user_notification(&request)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Tells the people of a change of `schedule_id`'s roster from `previous` to `new`, once
/// for each policy in service that pages the schedule, and tells each policy's feed and channels
/// (Node's `sendNotificationToUserOnScheduleHandoff`). Returns the policies it spoke for.
///
/// It is called before the new roster is stored: a failed read or send leaves the roster
/// as it was, so the next run tells them again - at worst twice, never not at all.
pub async fn tell_schedule_handoff(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    previous: &StoredRoster,
    new: &StoredRoster,
    turn: &HandoffTurn,
    now: DateTime<Utc>,
) -> Result<Vec<HandoffPolicy>, DomainError> {
    let attachments = read_attachments(deps.pool, schedule_id)
        .await
        .map_err(db_err)?;
    // Only rules that page the next person, or none: nobody to tell.
    let policies = group_handoff_policies(&attachments);
    let Some(project_id) = policies.first().map(|policy| policy.project_id) else {
        return Ok(policies);
    };

    let is_on_call_user_changed = previous.current_user_id != new.current_user_id;
    let policy_ids: Vec<Uuid> = policies.iter().map(|policy| policy.policy_id).collect();
    let reach = read_handoff_reach(
        deps,
        project_id,
        &policy_ids,
        is_on_call_user_changed
            .then_some(previous.current_user_id)
            .flatten(),
        &[
            previous.current_user_id,
            new.current_user_id,
            new.next_user_id,
        ],
        now,
    )
    .await;

    for policy in &policies {
        if is_on_call_user_changed {
            if let Some(ended) = previous.current_user_id {
                // "No longer on-call" for the policy only when nothing on it pages them any
                // more, and not while their turn is only between two of its windows.
                if reach.is_member(ended)
                    && !reach.is_still_paged_by(policy.policy_id)
                    && !turn.is_pausing
                {
                    // A shift that ends early - an override, a layer edited - ends now.
                    let ended_at =
                        previous
                            .handoff_at
                            .map(|handoff_at| if handoff_at > now { now } else { handoff_at });
                    tell(
                        deps,
                        HandoffNotice::Ended,
                        policy,
                        schedule_id,
                        ended,
                        NoticeShift {
                            starts_at: previous.start_at,
                            ends_at: ended_at,
                            turn_ends_at: None,
                            cover_link: String::new(),
                        },
                    )
                    .await?;
                }
            }

            // "You are now on-call" only to a member of the project, and not again while they
            // resume their own turn after its active hours closed: they were told when the turn
            // started.
            let started = new
                .current_user_id
                .filter(|started| reach.is_member(*started) && !turn.is_resuming);
            if let Some(started) = started {
                tell(
                    deps,
                    HandoffNotice::Started,
                    policy,
                    schedule_id,
                    started,
                    NoticeShift {
                        starts_at: new.start_at,
                        ends_at: new.handoff_at,
                        turn_ends_at: turn.current_turn_ends_at,
                        cover_link: String::new(),
                    },
                )
                .await?;
            }
        }

        // "You are next on-call" when who is next changed, to a member of the project.
        if previous.next_user_id != new.next_user_id {
            if let Some(next) = new.next_user_id.filter(|next| reach.is_member(*next)) {
                tell(
                    deps,
                    HandoffNotice::Next,
                    policy,
                    schedule_id,
                    next,
                    NoticeShift {
                        starts_at: new.next_start_at,
                        ends_at: new.next_handoff_at,
                        turn_ends_at: turn.next_turn_ends_at,
                        cover_link: cover_shift_link(
                            deps.public_base_url,
                            policy.project_id,
                            new.next_start_at,
                            turn.next_turn_ends_at.or(new.next_handoff_at),
                        ),
                    },
                )
                .await?;
            }
        }
    }

    // Each policy's feed and channels, once.
    for policy in &policies {
        let handoff = policy.handoff(schedule_id, previous, new, |id| reach.is_member(id));
        handoff_posts::post(deps.channels, deps.pool, &handoff, now).await;
    }
    Ok(policies)
}

/// The policies in service that page whoever is on call in `schedule_id`, if it is exactly one
/// (Node's `getSingleAttachedPolicyId`): the roster is then worked out with that policy's own
/// overrides too, as its pages are. With none or several, it follows the overrides of no policy.
pub async fn single_attached_policy_id(
    pool: &PgPool,
    schedule_id: Uuid,
) -> Result<Option<Uuid>, DomainError> {
    let policies: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT policy."_id"
           FROM "OnCallDutyPolicyEscalationRuleSchedule" paged
           JOIN "OnCallDutyPolicy" policy
             ON policy."_id" = paged."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
            AND NOT policy."isArchived"
           WHERE paged."onCallDutyPolicyScheduleId" = $1 AND paged."deletedAt" IS NULL
             AND COALESCE(paged."pageNextInRotation", FALSE) = FALSE"#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(match policies.as_slice() {
        [only] => Some(*only),
        _ => None,
    })
}

pub(crate) fn db_err(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "on-call schedule hand-off database error");
    DomainError::ServiceUnavailable(
        "Your request could not be completed right now. Please try again in a few minutes."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn rule(name: &str, order: Option<i32>) -> HandoffRule {
        HandoffRule {
            id: Uuid::new_v4(),
            name: name.to_string(),
            order,
        }
    }

    fn attachment(
        policy: (Uuid, &str),
        rule: &HandoffRule,
        page_next_in_rotation: bool,
    ) -> HandoffAttachment {
        HandoffAttachment {
            project_id: Uuid::nil(),
            page_next_in_rotation,
            policy: Some((policy.0, policy.1.to_string())),
            rule: Some(rule.clone()),
            schedule: Some(("Primary".to_string(), Some("Europe/Berlin".to_string()))),
        }
    }

    #[test]
    fn a_policy_is_told_once_with_each_rule_that_pages_whoever_is_on_call_in_order() {
        let payments = Uuid::new_v4();
        let search = Uuid::new_v4();
        let escalate = rule("Escalate", Some(3));
        let first = rule("First line", Some(1));
        let next_person = rule("Backup", Some(2));
        let unordered = rule("", None);
        let attachments = vec![
            attachment((payments, "Payments"), &escalate, false),
            attachment((search, "Search"), &unordered, false),
            attachment((payments, "Payments"), &first, false),
            // The same rule attached twice is one rule.
            attachment((payments, "Payments"), &first, false),
            // A rule that pages the next person in the rotation tells nobody.
            attachment((payments, "Payments"), &next_person, true),
            HandoffAttachment {
                policy: None,
                ..attachment((search, "Search"), &first, false)
            },
        ];
        let policies = group_handoff_policies(&attachments);
        assert_eq!(policies.len(), 2);
        assert_eq!(policies[0].policy_name, "Payments");
        assert_eq!(policies[0].rules, vec![first.clone(), escalate.clone()]);
        assert_eq!(policies[1].policy_name, "Search");
        assert_eq!(policies[1].rules, vec![unordered.clone()]);
        assert_eq!(
            handoff_rule_vars(&policies[0].rules),
            vec![
                ("escalationRuleName", "First line and Escalate".to_string()),
                ("escalationRuleOrder", "1 and 3".to_string()),
                ("hasSeveralEscalationRules", "true".to_string()),
            ]
        );
        assert_eq!(
            handoff_rule_vars(&policies[1].rules),
            vec![
                ("escalationRuleName", RULE_WITHOUT_NAME.to_string()),
                ("escalationRuleOrder", RULE_WITHOUT_ORDER.to_string()),
            ]
        );
        // Only rules that page the next person: nobody to tell.
        assert!(group_handoff_policies(&[attachment((payments, "P"), &first, true)]).is_empty());
    }

    /// What somebody is told of a shift on `schedule`, which the policy `policy` pages.
    fn told(notice: HandoffNotice, policy: Uuid, schedule: Uuid) -> SendUserNotificationRequest {
        let policy = HandoffPolicy {
            project_id: Uuid::nil(),
            policy_id: policy,
            policy_name: "Payments".to_string(),
            schedule_name: "Primary".to_string(),
            schedule_timezone: None,
            rules: vec![rule("First", Some(1))],
        };
        let reader = TimeReader {
            timezone: None,
            clock_format: None,
        };
        let shift = NoticeShift {
            starts_at: None,
            ends_at: None,
            turn_ends_at: None,
            cover_link: String::new(),
        };
        let (person, base_url) = (Uuid::nil(), "https://oneuptime.example.com/");
        handoff_request(notice, &policy, schedule, person, &reader, &shift, base_url)
    }

    fn vars_of(notice: HandoffNotice, policy: Uuid, schedule: Uuid) -> Map<String, Value> {
        told(notice, policy, schedule).email_envelope.vars
    }

    /// A push opens the schedule the shift is on, and so does the address in a WhatsApp message,
    /// which says that it is the schedule's. The email has a button to the policy.
    #[test]
    fn news_of_a_shift_opens_its_schedule() {
        let (policy, schedule) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let on_call = format!(
            "https://oneuptime.example.com/dashboard/{}/on-call-duty",
            Uuid::nil()
        );
        let page = format!("{on_call}/schedules/{schedule}");
        for notice in [
            HandoffNotice::Started,
            HandoffNotice::Ended,
            HandoffNotice::Next,
        ] {
            let told = told(notice, policy, schedule);
            assert_eq!(told.push_url.as_ref(), Some(&page), "{notice:?}");
            let whatsapp = told.whatsapp.map(|message| message.preview_text);
            assert!(
                whatsapp.is_some_and(|said| said.contains(&page)),
                "{notice:?}"
            );
            assert_eq!(
                told.email_envelope.vars["onCallPolicyViewLink"],
                format!("{on_call}/policies/{policy}")
            );
            assert!(!told.sms_message.contains("https://"), "{notice:?}");
        }
    }

    /// What says that a shift began stays on the screen of a browser until it is closed.
    #[test]
    fn only_a_shift_that_begins_stays_on_the_screen() {
        let stays = |notice| {
            let vars = vars_of(notice, Uuid::nil(), Uuid::nil());
            vars.get(PUSH_REQUIRE_INTERACTION_VAR) == Some(&Value::Bool(true))
        };
        assert!(stays(HandoffNotice::Started));
        assert!(!stays(HandoffNotice::Ended));
        assert!(!stays(HandoffNotice::Next));
    }

    /// Each schedule's, and each policy's a schedule is on: a browser shows them all.
    #[test]
    fn news_of_a_shift_takes_no_place_of_another_schedules_or_policys() {
        let mut tags = HashSet::new();
        for notice in [
            HandoffNotice::Started,
            HandoffNotice::Ended,
            HandoffNotice::Next,
        ] {
            for policy in [1, 2] {
                for schedule in [3, 4] {
                    let (policy, schedule) = (Uuid::from_u128(policy), Uuid::from_u128(schedule));
                    let tag = vars_of(notice, policy, schedule).remove(PUSH_TAG_VAR);
                    let tag = tag.map(|tag| tag.to_string()).unwrap_or_default();
                    assert!(tag.contains(&schedule.to_string()), "{tag}");
                    assert!(tag.contains(&policy.to_string()), "{tag}");
                    assert!(tags.insert(tag));
                }
            }
        }
    }

    #[test]
    fn names_are_joined_as_a_sentence_lists_them() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(join_names(&names(&[])), "");
        assert_eq!(join_names(&names(&[" Ana "])), "Ana");
        assert_eq!(join_names(&names(&["Ana", "", "Bob"])), "Ana and Bob");
        assert_eq!(join_names(&names(&["Ana", "Bob", "Cy"])), "Ana, Bob and Cy");
    }

    #[test]
    fn rules_without_an_order_come_after_the_rest_as_they_came() {
        let late = rule("late", None);
        let two = rule("two", Some(2));
        let one = rule("one", Some(1));
        let also_late = rule("also late", None);
        let other_two = rule("other two", Some(2));
        assert_eq!(
            rules_in_order(vec![
                late.clone(),
                two.clone(),
                one.clone(),
                also_late.clone(),
                other_two.clone()
            ]),
            vec![one, two, other_two, late, also_late]
        );
    }

    #[test]
    fn the_cover_link_asks_user_overrides_for_the_shift() {
        let project = Uuid::nil();
        let starts = Utc.with_ymd_and_hms(2026, 12, 17, 9, 0, 0).single();
        let ends = Utc.with_ymd_and_hms(2026, 12, 17, 17, 30, 0).single();
        assert_eq!(
            cover_shift_link("https://oneuptime.test/", project, starts, ends),
            format!(
                "https://oneuptime.test/dashboard/{project}/on-call-duty/user-overrides?coverStartsAt=2026-12-17T09%3A00%3A00.000Z&coverEndsAt=2026-12-17T17%3A30%3A00.000Z"
            )
        );
        assert_eq!(cover_shift_link("https://x", project, ends, starts), "");
        assert_eq!(cover_shift_link("https://x", project, None, ends), "");
    }

    #[test]
    fn a_roster_is_the_same_to_the_millisecond_and_with_no_turn_as_an_empty_one() {
        let at = Utc.with_ymd_and_hms(2026, 12, 17, 9, 0, 0).single();
        let roster = StoredRoster {
            current_user_id: Some(Uuid::nil()),
            handoff_at: at,
            turn_key: Some(String::new()),
            ..StoredRoster::default()
        };
        let same = StoredRoster {
            handoff_at: at.map(|at| at + chrono::Duration::microseconds(300)),
            turn_key: None,
            ..roster.clone()
        };
        assert!(roster.is_same(&same));
        let later = StoredRoster {
            handoff_at: at.map(|at| at + chrono::Duration::seconds(1)),
            ..roster.clone()
        };
        assert!(!roster.is_same(&later));
        let other_person = StoredRoster {
            current_user_id: Some(Uuid::new_v4()),
            ..roster.clone()
        };
        assert!(!roster.is_same(&other_person));
    }
}
