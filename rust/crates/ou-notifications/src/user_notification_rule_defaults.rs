//! The notification rules a way to be reached gets once it is verified
//! (Node's `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`).
//!
//! In every incident and alert severity, a rule of each on-call rule type -
//! an incident's, an alert's, and their episodes' - at each wait of the
//! project's default ladder for the method's channel (`Project.defaultPagingLadder`,
//! #7449), or one at once when the project has no default; none when the
//! default leaves the channel out. Then the two shift rules, going on call
//! and off call. A rule the person already has for the method is never
//! rewritten, and re-verifying a method never doubles their rules: each
//! severity and rule type is skipped where one exists.

use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// The longest wait a ladder step may have, in minutes (`MAX_PAGING_LADDER_WAIT_IN_MINUTES`).
const MAX_PAGING_LADDER_WAIT_IN_MINUTES: f64 = 1440.0;

/// How many steps a default may hold (`MAX_PAGING_LADDER_DEFAULT_STEPS`).
const MAX_PAGING_LADDER_DEFAULT_STEPS: usize = 20;

/// How many severities of a kind are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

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

/// A way to be reached that was just verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedNotificationMethod {
    /// A `UserTelegram` row.
    Telegram(Uuid),
}

impl VerifiedNotificationMethod {
    /// The rule column that names it.
    pub const fn column(self) -> &'static str {
        match self {
            Self::Telegram(_) => "userTelegramId",
        }
    }

    /// The channel a project's default ladder names it by.
    pub const fn channel(self) -> &'static str {
        match self {
            Self::Telegram(_) => "Telegram",
        }
    }

    /// Its row's id.
    pub const fn id(self) -> Uuid {
        match self {
            Self::Telegram(id) => id,
        }
    }
}

/// The waits of a project's default ladder for `channel`
/// (`getProjectDefaultLadderStepsForMethod`): none when the project has no
/// default - every card then pages at once - and an empty list when the
/// default leaves the channel out. Steps are read as Node reads them
/// (`readPagingLadderDefault`): a channel a default may name, a wait from 0
/// to a day, each channel at one wait once, by wait then gentlest first, 20
/// at most.
pub fn default_ladder_waits_for_channel(ladder: Option<&Value>, channel: &str) -> Option<Vec<i64>> {
    let entries = ladder.and_then(Value::as_array)?;
    let mut seen = HashSet::new();
    let mut steps: Vec<(i64, usize)> = Vec::new();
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
            steps.push((wait, channel_index));
        }
    }
    if steps.is_empty() {
        return None;
    }
    steps.sort_unstable();
    steps.truncate(MAX_PAGING_LADDER_DEFAULT_STEPS);
    Some(
        steps
            .into_iter()
            .filter(|(_, index)| PAGING_LADDER_DEFAULT_CHANNELS[*index] == channel)
            .map(|(wait, _)| wait)
            .collect(),
    )
}

fn db(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

/// The ids of a project's severities of one kind.
async fn severity_ids(pool: &PgPool, table: &str, project_id: Uuid) -> Result<Vec<Uuid>, DbError> {
    let sql = format!(
        r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT $2"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(db)
}

/// Whether the person has a rule of `rule_type` for the method, in the
/// severity when one is given.
async fn has_rule(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    method: VerifiedNotificationMethod,
    rule_type: &str,
    severity: Option<(&str, Uuid)>,
) -> Result<bool, DbError> {
    let column = method.column();
    let (severity_clause, severity_id) = match severity {
        Some((severity_column, id)) => (format!(r#" AND "{severity_column}" = $5"#), Some(id)),
        None => (String::new(), None),
    };
    let sql = format!(
        r#"SELECT EXISTS (
             SELECT 1 FROM "UserNotificationRule"
             WHERE "projectId" = $1 AND "userId" = $2 AND "{column}" = $3
               AND "ruleType" = $4 AND "deletedAt" IS NULL{severity_clause}
           )"#
    );
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(user_id)
        .bind(method.id())
        .bind(rule_type);
    if let Some(id) = severity_id {
        query = query.bind(id);
    }
    query.fetch_one(pool).await.map_err(db)
}

/// Creates one rule through the service, its hooks and all, as OneUptime.
async fn create_rule(service: &PgService, row: Map<String, Value>) -> Result<(), DbError> {
    let table = find_table("UserNotificationRule")
        .ok_or_else(|| DbError::Database("UserNotificationRule table missing".to_string()))?;
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map(|_| ())
}

/// Adds the default rules of a method just verified, and answers how many it
/// added. A project's ladder that cannot be read pages at once, as Node's
/// does: a verification never fails for it.
pub async fn add_default_notification_rules_for_verified_method(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    user_id: Uuid,
    method: VerifiedNotificationMethod,
) -> Result<u32, DbError> {
    let ladder: Option<Value> = match sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "defaultPagingLadder" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(ladder) => ladder.flatten(),
        Err(err) => {
            tracing::error!(error = %err, "Could not read the project's default ladder.");
            None
        }
    };
    let waits = default_ladder_waits_for_channel(ladder.as_ref(), method.channel())
        .unwrap_or_else(|| vec![0]);

    let base = |rule_type: &str| {
        let mut row = Map::new();
        row.insert("projectId".to_string(), json!(project_id.to_string()));
        row.insert("userId".to_string(), json!(user_id.to_string()));
        row.insert(method.column().to_string(), json!(method.id().to_string()));
        row.insert("ruleType".to_string(), json!(rule_type));
        row
    };

    let mut added = 0u32;
    if !waits.is_empty() {
        let incident_severities = severity_ids(pool, "IncidentSeverity", project_id).await?;
        let alert_severities = severity_ids(pool, "AlertSeverity", project_id).await?;
        for (rule_type, severity_column) in SEVERITY_SCOPED_RULE_TYPES {
            let severities = if severity_column == "incidentSeverityId" {
                &incident_severities
            } else {
                &alert_severities
            };
            for severity_id in severities {
                if has_rule(
                    pool,
                    project_id,
                    user_id,
                    method,
                    rule_type,
                    Some((severity_column, *severity_id)),
                )
                .await?
                {
                    continue;
                }
                for wait in &waits {
                    let mut row = base(rule_type);
                    row.insert(severity_column.to_string(), json!(severity_id.to_string()));
                    row.insert("notifyAfterMinutes".to_string(), json!(wait));
                    create_rule(service, row).await?;
                    added = added.saturating_add(1);
                }
            }
        }
    }

    for rule_type in SHIFT_RULE_TYPES {
        if has_rule(pool, project_id, user_id, method, rule_type, None).await? {
            continue;
        }
        let mut row = base(rule_type);
        row.insert("notifyAfterMinutes".to_string(), json!(0));
        create_rule(service, row).await?;
        added = added.saturating_add(1);
    }
    Ok(added)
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
}
