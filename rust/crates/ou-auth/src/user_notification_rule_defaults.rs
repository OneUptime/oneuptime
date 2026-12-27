//! The notification rules a way to be reached gets once it is verified, and the address of an
//! account once its owner joins a project (Node's
//! `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`).
//!
//! In every incident and alert severity, a rule of each on-call rule type -
//! an incident's, an alert's, and their episodes' - at each wait of the
//! project's default ladder for the method's channel (`Project.defaultPagingLadder`,
//! #7449), or one at once when the project has no default (and always at once
//! for a custom channel, which a project default never filters); none when the
//! default leaves the channel out. Then the two shift rules, going on call
//! and off call. A rule the person already has for the method is never
//! rewritten, and re-verifying a method never doubles their rules: each
//! severity and rule type is skipped where one exists.

use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::HashSet;
use uuid::Uuid;

/// The longest wait a ladder step may have, in minutes (`MAX_PAGING_LADDER_WAIT_IN_MINUTES`).
const MAX_PAGING_LADDER_WAIT_IN_MINUTES: f64 = 1440.0;

/// How many steps a default may hold (`MAX_PAGING_LADDER_DEFAULT_STEPS`).
const MAX_PAGING_LADDER_DEFAULT_STEPS: usize = 20;

/// How many severities of a kind are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// Default push sound level when a push step does not state one (`DEFAULT_PUSH_NOTIFICATION_LEVEL`).
const DEFAULT_PUSH_NOTIFICATION_LEVEL: &str = "Critical";

/// Who writes default rules created automatically on verification.
const SYSTEM_ACTOR: &str = "System";

/// The channels a default may name, gentlest first (`PAGING_LADDER_DEFAULT_CHANNELS`).
const PAGING_LADDER_DEFAULT_CHANNELS: [&str; 10] = [
    "Push",
    "Email",
    "SMS",
    "Call",
    "WhatsApp",
    "Telegram",
    "Slack",
    "MicrosoftTeams",
    "Mattermost",
    "Webhook",
];

/// The severity-scoped rule types, each with the severity column it is scoped by.
const SEVERITY_SCOPED_RULE_TYPES: [(&str, &str); 4] = [
    (
        "When incident on-call policy is executed",
        "incidentSeverityId",
    ),
    ("When alert on-call policy is executed", "alertSeverityId"),
    (
        "When alert episode on-call policy is executed",
        "alertSeverityId",
    ),
    (
        "When incident episode on-call policy is executed",
        "incidentSeverityId",
    ),
];

/// The shift rules, which have no severity.
const SHIFT_RULE_TYPES: [&str; 2] = ["When user goes on call", "When user goes off call"];

/// A way to be reached that was just verified (or a custom channel added to
/// everyone's rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id")]
pub enum VerifiedNotificationMethod {
    /// A `UserEmail` row.
    Email(Uuid),
    /// A `UserSMS` row.
    Sms(Uuid),
    /// A `UserCall` row.
    Call(Uuid),
    /// A `UserWhatsApp` row.
    WhatsApp(Uuid),
    /// A `UserTelegram` row.
    Telegram(Uuid),
    /// A `UserPush` row.
    Push(Uuid),
    /// A `UserSlack` row.
    Slack(Uuid),
    /// A `UserMicrosoftTeams` row.
    MicrosoftTeams(Uuid),
    /// A `UserMattermost` row.
    Mattermost(Uuid),
    /// A `UserWebhook` row.
    Webhook(Uuid),
    /// A `CustomNotificationChannel` row (never filtered by `Project.defaultPagingLadder`).
    CustomChannel(Uuid),
}

impl VerifiedNotificationMethod {
    /// The table of its row.
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Email(_) => "UserEmail",
            Self::Sms(_) => "UserSMS",
            Self::Call(_) => "UserCall",
            Self::WhatsApp(_) => "UserWhatsApp",
            Self::Telegram(_) => "UserTelegram",
            Self::Push(_) => "UserPush",
            Self::Slack(_) => "UserSlack",
            Self::MicrosoftTeams(_) => "UserMicrosoftTeams",
            Self::Mattermost(_) => "UserMattermost",
            Self::Webhook(_) => "UserWebhook",
            Self::CustomChannel(_) => "CustomNotificationChannel",
        }
    }

    /// The `UserNotificationRule` column that names it.
    pub const fn column(self) -> &'static str {
        match self {
            Self::Email(_) => "userEmailId",
            Self::Sms(_) => "userSmsId",
            Self::Call(_) => "userCallId",
            Self::WhatsApp(_) => "userWhatsAppId",
            Self::Telegram(_) => "userTelegramId",
            Self::Push(_) => "userPushId",
            Self::Slack(_) => "userSlackId",
            Self::MicrosoftTeams(_) => "userMicrosoftTeamsId",
            Self::Mattermost(_) => "userMattermostId",
            Self::Webhook(_) => "userWebhookId",
            Self::CustomChannel(_) => "customNotificationChannelId",
        }
    }

    /// The channel a project's default ladder names it by, or `None` for a
    /// custom channel (which a project's default ladder never filters).
    pub const fn channel(self) -> Option<&'static str> {
        match self {
            Self::Email(_) => Some("Email"),
            Self::Sms(_) => Some("SMS"),
            Self::Call(_) => Some("Call"),
            Self::WhatsApp(_) => Some("WhatsApp"),
            Self::Telegram(_) => Some("Telegram"),
            Self::Push(_) => Some("Push"),
            Self::Slack(_) => Some("Slack"),
            Self::MicrosoftTeams(_) => Some("MicrosoftTeams"),
            Self::Mattermost(_) => Some("Mattermost"),
            Self::Webhook(_) => Some("Webhook"),
            Self::CustomChannel(_) => None,
        }
    }

    /// Its row's id.
    pub const fn id(self) -> Uuid {
        match self {
            Self::Email(id)
            | Self::Sms(id)
            | Self::Call(id)
            | Self::WhatsApp(id)
            | Self::Telegram(id)
            | Self::Push(id)
            | Self::Slack(id)
            | Self::MicrosoftTeams(id)
            | Self::Mattermost(id)
            | Self::Webhook(id)
            | Self::CustomChannel(id) => id,
        }
    }
}

/// One step a project's default ladder gives a verified method
/// (`PagingLadderDefaultStep`). Push steps carry explicit sound level and repeat
/// interval (defaulting to `"Critical"` and `0`, matching Node's
/// `normalizePagingLadderStep`); non-push steps carry `None` for both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultRuleStep {
    /// Whole minutes to wait before notifying (`0..=1440`).
    pub notify_after_minutes: i64,
    /// Sound level for Push steps (`"Critical"` or `"Standard"`).
    pub push_notification_level: Option<String>,
    /// Repeat cadence in minutes for Push steps (`0` = no repeat).
    pub repeat_every_minutes: Option<i64>,
}

impl DefaultRuleStep {
    /// One immediate step at 0 minutes, used when a project has no default
    /// ladder or for custom channels.
    pub const fn immediate() -> Self {
        Self {
            notify_after_minutes: 0,
            push_notification_level: None,
            repeat_every_minutes: None,
        }
    }
}

/// Where the project's `defaultPagingLadder` comes from when writing default
/// rules.
#[derive(Debug, Clone, Copy)]
pub enum DefaultLadderSource<'a> {
    /// Read `Project.defaultPagingLadder` from PostgreSQL.
    ReadFromProject,
    /// Use the `Project.defaultPagingLadder` JSON value the caller already read.
    Provided(Option<&'a Value>),
}

fn read_push_level(value: Option<&Value>) -> String {
    match value.and_then(Value::as_str) {
        Some("Critical") => "Critical".to_string(),
        Some("Standard") => "Standard".to_string(),
        _ => DEFAULT_PUSH_NOTIFICATION_LEVEL.to_string(),
    }
}

fn read_push_repeat(value: Option<&Value>) -> i64 {
    match value.and_then(Value::as_f64) {
        Some(repeat) if repeat.is_finite() && repeat > 0.0 => repeat.round() as i64,
        _ => 0,
    }
}

/// The steps of a project's default ladder for `channel`
/// (`getProjectDefaultLadderStepsForMethod`): `None` when the project has no
/// default - every card then pages at once - and `Some(vec![])` when the
/// default leaves `channel` out. Steps are read as Node reads them
/// (`readPagingLadderDefault`): a channel a default may name, a wait from 0
/// to a day, each channel at one wait once (first step wins), ordered by wait
/// then gentlest first, 20 at most, with Push steps carrying explicit
/// `pushNotificationLevel` and `repeatEveryMinutes`.
pub fn default_ladder_steps_for_channel(
    ladder: Option<&Value>,
    channel: &str,
) -> Option<Vec<DefaultRuleStep>> {
    let entries = ladder.and_then(Value::as_array)?;
    let mut seen = HashSet::new();
    let mut steps: Vec<(i64, usize, DefaultRuleStep)> = Vec::new();
    for entry in entries {
        let Some(step) = entry.as_object() else {
            continue;
        };
        let Some(channel_index) = step
            .get("channel")
            .and_then(Value::as_str)
            .and_then(|name| {
                PAGING_LADDER_DEFAULT_CHANNELS
                    .iter()
                    .position(|c| *c == name)
            })
        else {
            continue;
        };
        let Some(wait) = step
            .get("notifyAfterMinutes")
            .and_then(Value::as_f64)
            .filter(|wait| {
                wait.is_finite() && *wait >= 0.0 && *wait <= MAX_PAGING_LADDER_WAIT_IN_MINUTES
            })
        else {
            continue;
        };
        // Whole minutes, as `Math.round` makes them: the range above keeps it small.
        let wait = wait.round() as i64;
        if seen.insert((channel_index, wait)) {
            let (push_notification_level, repeat_every_minutes) =
                if PAGING_LADDER_DEFAULT_CHANNELS[channel_index] == "Push" {
                    (
                        Some(read_push_level(step.get("pushNotificationLevel"))),
                        Some(read_push_repeat(step.get("repeatEveryMinutes"))),
                    )
                } else {
                    (None, None)
                };
            steps.push((
                wait,
                channel_index,
                DefaultRuleStep {
                    notify_after_minutes: wait,
                    push_notification_level,
                    repeat_every_minutes,
                },
            ));
        }
    }
    if steps.is_empty() {
        return None;
    }
    steps.sort_by_key(|(wait, channel_index, _)| (*wait, *channel_index));
    steps.truncate(MAX_PAGING_LADDER_DEFAULT_STEPS);
    Some(
        steps
            .into_iter()
            .filter(|(_, index, _)| PAGING_LADDER_DEFAULT_CHANNELS[*index] == channel)
            .map(|(_, _, step)| step)
            .collect(),
    )
}

/// The waits of a project's default ladder for `channel`
/// (convenience wrapper over [`default_ladder_steps_for_channel`]).
pub fn default_ladder_waits_for_channel(ladder: Option<&Value>, channel: &str) -> Option<Vec<i64>> {
    default_ladder_steps_for_channel(ladder, channel).map(|steps| {
        steps
            .into_iter()
            .map(|step| step.notify_after_minutes)
            .collect()
    })
}

/// Whose rules: a person in one project.
#[derive(Debug, Clone, Copy)]
struct RuleOwner {
    project_id: Uuid,
    user_id: Uuid,
}

/// A default rule a method has not got yet.
struct DefaultRule {
    rule_type: &'static str,
    /// The severity it is for and the column that names it; `None` for a shift rule.
    severity: Option<(&'static str, Uuid)>,
    step: DefaultRuleStep,
}

fn db(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

async fn read_project_default_ladder(
    conn: &mut PgConnection,
    project_id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let ladder: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "defaultPagingLadder" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(conn)
    .await?;
    Ok(ladder.flatten())
}

/// The steps a method of `channel` gets in every severity of the project; an error when the
/// project's default ladder cannot be read, which is not the same as none. A custom channel has no
/// channel a default ladder names ([`VerifiedNotificationMethod::channel`]): it is never filtered
/// by one.
pub(crate) async fn default_steps(
    conn: &mut PgConnection,
    project_id: Uuid,
    channel: Option<&str>,
    ladder: DefaultLadderSource<'_>,
) -> Result<Vec<DefaultRuleStep>, sqlx::Error> {
    let Some(channel) = channel else {
        return Ok(vec![DefaultRuleStep::immediate()]);
    };
    let loaded;
    let ladder = match ladder {
        DefaultLadderSource::ReadFromProject => {
            loaded = read_project_default_ladder(conn, project_id).await?;
            loaded.as_ref()
        }
        DefaultLadderSource::Provided(provided) => provided,
    };
    Ok(default_ladder_steps_for_channel(ladder, channel)
        .unwrap_or_else(|| vec![DefaultRuleStep::immediate()]))
}

/// The ids of a project's severities of one kind, deterministically ordered.
async fn severity_ids(
    conn: &mut PgConnection,
    table: &str,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(conn)
        .await
}

/// The default rules `method` has not got yet: a rule at each of `steps` for every severity and
/// on-call rule type it has none for, and the shift rules. Where its owner turned the notifications
/// off, with an opt-out and no rule of any method beside it, they stay off.
async fn missing_rules(
    conn: &mut PgConnection,
    owner: RuleOwner,
    method: VerifiedNotificationMethod,
    steps: &[DefaultRuleStep],
) -> Result<Vec<DefaultRule>, sqlx::Error> {
    let settled: Vec<(String, Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "ruleType", "incidentSeverityId", "alertSeverityId"
               FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               GROUP BY "ruleType", "incidentSeverityId", "alertSeverityId"
               HAVING bool_or("{}" = $3) OR bool_and(COALESCE("isOptOut", false))"#,
            method.column()
        )))
        .bind(owner.project_id)
        .bind(owner.user_id)
        .bind(method.id())
        .fetch_all(&mut *conn)
        .await?;

    let mut missing = Vec::new();
    if !steps.is_empty() {
        let incident_severities =
            severity_ids(&mut *conn, "IncidentSeverity", owner.project_id).await?;
        let alert_severities = severity_ids(&mut *conn, "AlertSeverity", owner.project_id).await?;
        for (rule_type, severity_column) in SEVERITY_SCOPED_RULE_TYPES {
            let is_incident = severity_column == "incidentSeverityId";
            let severities = if is_incident {
                &incident_severities
            } else {
                &alert_severities
            };
            for &severity_id in severities {
                let is_settled = settled.iter().any(|(kind, incident, alert)| {
                    kind == rule_type
                        && *(if is_incident { incident } else { alert }) == Some(severity_id)
                });
                if is_settled {
                    continue;
                }
                missing.extend(steps.iter().map(|step| DefaultRule {
                    rule_type,
                    severity: Some((severity_column, severity_id)),
                    step: step.clone(),
                }));
            }
        }
    }
    for rule_type in SHIFT_RULE_TYPES {
        if !settled.iter().any(|(kind, _, _)| kind == rule_type) {
            missing.push(DefaultRule {
                rule_type,
                severity: None,
                step: DefaultRuleStep::immediate(),
            });
        }
    }
    Ok(missing)
}

/// Creates one rule through `service`, which runs its model hooks and audit log.
async fn create_rule(
    service: &PgService,
    owner: RuleOwner,
    method: VerifiedNotificationMethod,
    rule: &DefaultRule,
) -> Result<(), DbError> {
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(owner.project_id.to_string()));
    row.insert("userId".to_string(), json!(owner.user_id.to_string()));
    row.insert(method.column().to_string(), json!(method.id().to_string()));
    row.insert("ruleType".to_string(), json!(rule.rule_type));
    if let Some((severity_column, severity_id)) = rule.severity {
        row.insert(severity_column.to_string(), json!(severity_id.to_string()));
    }
    row.insert(
        "notifyAfterMinutes".to_string(),
        json!(rule.step.notify_after_minutes),
    );
    if matches!(method, VerifiedNotificationMethod::Push(_)) {
        if let Some(level) = &rule.step.push_notification_level {
            row.insert("pushNotificationLevel".to_string(), json!(level));
        }
        if let Some(repeat) = rule.step.repeat_every_minutes {
            row.insert("repeatEveryMinutes".to_string(), json!(repeat));
        }
    }
    let table = find_table("UserNotificationRule")
        .ok_or_else(|| DbError::Database("UserNotificationRule table missing".to_string()))?;
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map(|_| ())
}

/// Writes one rule straight into the table.
async fn insert_rule(
    conn: &mut PgConnection,
    owner: RuleOwner,
    method: VerifiedNotificationMethod,
    rule: &DefaultRule,
) -> Result<(), sqlx::Error> {
    let method_column = method.column();
    let (incident_severity_id, alert_severity_id) = match rule.severity {
        Some(("incidentSeverityId", id)) => (Some(id), None),
        Some((_, id)) => (None, Some(id)),
        None => (None, None),
    };
    let is_push = matches!(method, VerifiedNotificationMethod::Push(_));
    let push_level = rule
        .step
        .push_notification_level
        .as_deref()
        .filter(|_| is_push);
    let repeat_every = rule
        .step
        .repeat_every_minutes
        .filter(|_| is_push)
        .map(|repeat| i32::try_from(repeat).unwrap_or(0));
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", "version", "projectId", "userId", "ruleType", "{method_column}",
            "incidentSeverityId", "alertSeverityId", "notifyAfterMinutes",
            "pushNotificationLevel", "repeatEveryMinutes",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8,
                   COALESCE($9, '{DEFAULT_PUSH_NOTIFICATION_LEVEL}'),
                   COALESCE($10, 0),
                   $11, now(), now())"#
    )))
    .bind(Uuid::new_v4())
    .bind(owner.project_id)
    .bind(owner.user_id)
    .bind(rule.rule_type)
    .bind(method.id())
    .bind(incident_severity_id)
    .bind(alert_severity_id)
    .bind(i32::try_from(rule.step.notify_after_minutes).unwrap_or(0))
    .bind(push_level)
    .bind(repeat_every)
    .bind(SYSTEM_ACTOR)
    .execute(conn)
    .await?;
    Ok(())
}

/// Holds a person's defaults in a project for the rest of `conn`'s transaction: of two requests
/// that add the same rules at once, the second waits and finds them written.
pub(crate) async fn lock_defaults(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("default-notif-settings:{project_id}:{user_id}"))
        .execute(conn)
        .await
        .map(drop)
}

/// Writes the default rules `method` has not got yet in `conn`'s transaction, which holds the
/// person's defaults ([`lock_defaults`]), and answers how many it added.
pub(crate) async fn insert_default_rules(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    method: VerifiedNotificationMethod,
    steps: &[DefaultRuleStep],
) -> Result<u32, sqlx::Error> {
    let owner = RuleOwner {
        project_id,
        user_id,
    };
    let missing = missing_rules(&mut *conn, owner, method, steps).await?;
    for rule in &missing {
        insert_rule(&mut *conn, owner, method, rule).await?;
    }
    Ok(u32::try_from(missing.len()).unwrap_or(u32::MAX))
}

/// Adds the default rules of a method just verified through `service`, reading
/// `Project.defaultPagingLadder` from `pool`, and answers how many it added.
/// A ladder that cannot be read never counts as none: nothing is added, and this
/// fails.
#[cfg(any(test, feature = "testing"))]
pub async fn add_default_notification_rules_for_verified_method(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    user_id: Uuid,
    method: VerifiedNotificationMethod,
) -> Result<u32, DbError> {
    add_default_notification_rules_for_verified_method_with_options(
        pool,
        Some(service),
        project_id,
        user_id,
        method,
        DefaultLadderSource::ReadFromProject,
    )
    .await
}

/// Adds the default rules of a verified method or custom channel, parameterized
/// by whether writes run through a `PgService` (with its hooks) or direct SQL
/// and whether `Project.defaultPagingLadder` is read from `pool` or provided by
/// the caller. Returns how many rules were created.
pub async fn add_default_notification_rules_for_verified_method_with_options(
    pool: &PgPool,
    service: Option<&PgService>,
    project_id: Uuid,
    user_id: Uuid,
    method: VerifiedNotificationMethod,
    ladder: DefaultLadderSource<'_>,
) -> Result<u32, DbError> {
    let steps = {
        let mut conn = pool.acquire().await.map_err(db)?;
        default_steps(&mut conn, project_id, method.channel(), ladder)
            .await
            .map_err(db)?
    };
    let Some(service) = service else {
        let mut tx = pool.begin().await.map_err(db)?;
        lock_defaults(&mut tx, project_id, user_id)
            .await
            .map_err(db)?;
        let added = insert_default_rules(&mut tx, project_id, user_id, method, &steps)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(added);
    };
    let owner = RuleOwner {
        project_id,
        user_id,
    };
    // Read first: the service takes a connection of its own for each rule.
    let missing = {
        let mut conn = pool.acquire().await.map_err(db)?;
        missing_rules(&mut conn, owner, method, &steps)
            .await
            .map_err(db)?
    };
    for rule in &missing {
        create_rule(service, owner, method, rule).await?;
    }
    Ok(u32::try_from(missing.len()).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_ladder_is_read_as_node_reads_it() {
        assert_eq!(default_ladder_waits_for_channel(None, "Telegram"), None);
        assert_eq!(
            default_ladder_waits_for_channel(Some(&json!([])), "Telegram"),
            None
        );
        let ladder = json!([
            { "channel": "Telegram", "notifyAfterMinutes": 10 },
            { "channel": "Push", "notifyAfterMinutes": 0 },
            { "channel": "Telegram", "notifyAfterMinutes": 2.4 },
            { "channel": "Telegram", "notifyAfterMinutes": 10 },
            { "channel": "Telegram", "notifyAfterMinutes": 5000 },
            { "channel": "Fax", "notifyAfterMinutes": 1 },
        ]);
        assert_eq!(
            default_ladder_waits_for_channel(Some(&ladder), "Telegram"),
            Some(vec![2, 10])
        );
        let without = json!([{ "channel": "SMS", "notifyAfterMinutes": 0 }]);
        assert_eq!(
            default_ladder_waits_for_channel(Some(&without), "Telegram"),
            Some(Vec::new())
        );
    }

    #[test]
    fn push_steps_carry_sound_level_and_repeat_and_non_push_steps_leave_them_off() {
        let ladder = json!([
            {
                "channel": "Push",
                "notifyAfterMinutes": 5,
                "pushNotificationLevel": "Standard",
                "repeatEveryMinutes": 10
            },
            {
                "channel": "Push",
                "notifyAfterMinutes": 5,
                "pushNotificationLevel": "Critical",
                "repeatEveryMinutes": 1
            },
            {
                "channel": "Push",
                "notifyAfterMinutes": 0
            },
            {
                "channel": "SMS",
                "notifyAfterMinutes": 5,
                "pushNotificationLevel": "Standard",
                "repeatEveryMinutes": 10
            }
        ]);
        // Ordered by wait; duplicate (Push, 5) keeps the first step's settings;
        // missing Push settings default to Critical and 0.
        assert_eq!(
            default_ladder_steps_for_channel(Some(&ladder), "Push"),
            Some(vec![
                DefaultRuleStep {
                    notify_after_minutes: 0,
                    push_notification_level: Some("Critical".to_string()),
                    repeat_every_minutes: Some(0),
                },
                DefaultRuleStep {
                    notify_after_minutes: 5,
                    push_notification_level: Some("Standard".to_string()),
                    repeat_every_minutes: Some(10),
                },
            ])
        );
        assert_eq!(
            default_ladder_steps_for_channel(Some(&ladder), "SMS"),
            Some(vec![DefaultRuleStep {
                notify_after_minutes: 5,
                push_notification_level: None,
                repeat_every_minutes: None,
            }])
        );
    }

    #[test]
    fn a_ladder_is_capped_at_twenty_steps_after_ordering_by_wait_then_gentleness() {
        // 20 Push steps at minutes 0..20 plus a Call step at minute 20:
        // the 20-step cap drops the 21st step so Call is left out.
        let mut raw: Vec<Value> = (0..20)
            .map(|wait| json!({ "channel": "Push", "notifyAfterMinutes": wait }))
            .collect();
        raw.push(json!({ "channel": "Call", "notifyAfterMinutes": 20 }));
        let ladder = Value::Array(raw);
        assert_eq!(
            default_ladder_waits_for_channel(Some(&ladder), "Call"),
            Some(Vec::new())
        );
        assert_eq!(
            default_ladder_waits_for_channel(Some(&ladder), "Push").map(|v| v.len()),
            Some(20)
        );
    }

    #[test]
    fn every_verified_method_names_its_column_and_channel() {
        let id = Uuid::from_u128(1);
        for (method, column, channel) in [
            (
                VerifiedNotificationMethod::Email(id),
                "userEmailId",
                Some("Email"),
            ),
            (
                VerifiedNotificationMethod::Sms(id),
                "userSmsId",
                Some("SMS"),
            ),
            (
                VerifiedNotificationMethod::Call(id),
                "userCallId",
                Some("Call"),
            ),
            (
                VerifiedNotificationMethod::WhatsApp(id),
                "userWhatsAppId",
                Some("WhatsApp"),
            ),
            (
                VerifiedNotificationMethod::Telegram(id),
                "userTelegramId",
                Some("Telegram"),
            ),
            (
                VerifiedNotificationMethod::Push(id),
                "userPushId",
                Some("Push"),
            ),
            (
                VerifiedNotificationMethod::Slack(id),
                "userSlackId",
                Some("Slack"),
            ),
            (
                VerifiedNotificationMethod::MicrosoftTeams(id),
                "userMicrosoftTeamsId",
                Some("MicrosoftTeams"),
            ),
            (
                VerifiedNotificationMethod::Mattermost(id),
                "userMattermostId",
                Some("Mattermost"),
            ),
            (
                VerifiedNotificationMethod::Webhook(id),
                "userWebhookId",
                Some("Webhook"),
            ),
            (
                VerifiedNotificationMethod::CustomChannel(id),
                "customNotificationChannelId",
                None,
            ),
        ] {
            assert_eq!(method.column(), column);
            assert_eq!(method.channel(), channel);
            assert_eq!(method.id(), id);
        }
    }
}
