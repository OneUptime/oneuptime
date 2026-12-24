//! What a workspace summary says: the records of its window that its filters keep, read a
//! page at a time and counted as they are read (`WorkspaceSummaryWindowTally`), and the
//! message made of them (`buildSummaryMessageBlocks`) - the total, the breakdowns, the mean
//! times to acknowledge and to resolve, the resources affected and the list with links, as
//! its items ask.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::told_to_others::ToldRecord;
use ou_notifications::rules::{does_condition_value_match, ConditionType, ConditionValue};
use ou_notifications::workspace_bot_posts::PostBlock;
use ou_tz::Tz;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::affected_resources;

/// How many records a summary lists at most (`SUMMARY_LIST_LIMIT`).
pub const SUMMARY_LIST_LIMIT: usize = 50;

/// How many of a window's records are read at a time (`SUMMARY_WINDOW_PAGE_SIZE`).
const WINDOW_PAGE_SIZE: i64 = 1000;

/// What a summary is of (`WorkspaceNotificationSummaryType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
}

impl SummaryKind {
    /// The type a summary names.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Incident" => Some(Self::Incident),
            "Alert" => Some(Self::Alert),
            "Incident Episode" => Some(Self::IncidentEpisode),
            "Alert Episode" => Some(Self::AlertEpisode),
            _ => None,
        }
    }

    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "Incident Episode",
            Self::AlertEpisode => "Alert Episode",
        }
    }
}

/// What a summary includes (`WorkspaceNotificationSummaryItem`).
pub mod items {
    pub const ALL: &str = "All";
    pub const TOTAL_COUNT: &str = "Total Count";
    pub const LIST_WITH_LINKS: &str = "List with Links";
    pub const WHO_ACKNOWLEDGED: &str = "Who Acknowledged";
    pub const WHO_RESOLVED: &str = "Who Resolved";
    pub const TIME_TO_ACKNOWLEDGE: &str = "Time to Acknowledge";
    pub const TIME_TO_RESOLVE: &str = "Time to Resolve";
    pub const RESOURCES_AFFECTED: &str = "Resources Affected";
    pub const SEVERITY_BREAKDOWN: &str = "Severity Breakdown";
    pub const STATE_BREAKDOWN: &str = "State Breakdown";
}

/// Whether a summary includes `item` (`has`): `All` includes everything.
fn has(summary_items: &[String], item: &str) -> bool {
    summary_items.iter().any(|i| i == items::ALL || i == item)
}

/// Bold Markdown of a text (`bold`).
fn bold(text: &str) -> MarkdownText {
    FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(text)])
}

/// Bold Markdown of Markdown.
fn bold_markdown(markdown: &MarkdownText) -> MarkdownText {
    FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Markdown(markdown)])
}

/// A link whose words are text (`link`).
fn link(url: &str, text: &str) -> MarkdownText {
    FeedMarkdown::template(
        &["[", "](", ")"],
        &[MarkdownArg::Text(text), MarkdownArg::Text(url)],
    )
}

/// Markdown parts joined by `separator`.
fn join(parts: &[MarkdownText], separator: &str) -> MarkdownText {
    let args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, separator)
}

/// A duration in minutes, as people read it (`formatDuration`): `2d 3h 5m`.
pub fn format_duration(total_minutes: i64) -> String {
    if total_minutes < 1 {
        return "< 1m".to_string();
    }
    let days = total_minutes / 1_440;
    let hours = (total_minutes % 1_440) / 60;
    let minutes = total_minutes % 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 || parts.is_empty() {
        parts.push(format!("{minutes}m"));
    }
    parts.join(" ")
}

/// A day of the reporting period, as the summary's time zone reads it
/// (`formatDate`, `MMM D, YYYY`).
pub fn format_date(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone).format("%b %-d, %Y").to_string()
}

/// The whole minutes from one time to another: none where the other is the earlier one, as on a
/// record's page.
fn minutes_between(from: DateTime<Utc>, to: DateTime<Utc>) -> i64 {
    (to - from).num_minutes().max(0)
}

/// A project's states of one kind, by Node's one rule
/// (`ResolvedStateUtil`, `AcknowledgedStateUtil`): resolved at or below the
/// first state flagged resolved, acknowledged at or below the first flagged
/// acknowledged, or resolved.
#[derive(Debug, Default)]
struct StateRules {
    states: HashMap<Uuid, (Option<i64>, bool, bool)>,
    acknowledged_order: Option<i64>,
    resolved_order: Option<i64>,
}

impl StateRules {
    async fn read(pool: &PgPool, table: &str, project_id: Uuid) -> Result<Self, sqlx::Error> {
        let sql = format!(
            r#"SELECT "_id", "order", "isAcknowledgedState", "isResolvedState" FROM "{table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC, "_id" ASC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .fetch_all(pool)
            .await?;
        let mut rules = Self::default();
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let order: Option<i16> = row.try_get("order")?;
            let order = order.map(i64::from);
            let is_ack: bool = row.try_get("isAcknowledgedState")?;
            let is_resolved: bool = row.try_get("isResolvedState")?;
            if is_ack && rules.acknowledged_order.is_none() {
                rules.acknowledged_order = order;
            }
            if is_resolved && rules.resolved_order.is_none() {
                rules.resolved_order = order;
            }
            rules.states.insert(id, (order, is_ack, is_resolved));
        }
        Ok(rules)
    }

    fn is_resolved(&self, state_id: Option<Uuid>) -> bool {
        let Some((order, _, is_resolved)) = state_id.and_then(|id| self.states.get(&id)) else {
            return false;
        };
        *is_resolved
            || matches!((order, self.resolved_order), (Some(order), Some(at)) if order >= &at)
    }

    fn is_acknowledged(&self, state_id: Option<Uuid>) -> bool {
        if self.is_resolved(state_id) {
            return true;
        }
        let Some((order, is_ack, _)) = state_id.and_then(|id| self.states.get(&id)) else {
            return false;
        };
        *is_ack
            || matches!((order, self.acknowledged_order), (Some(order), Some(at)) if order >= &at)
    }
}

/// How a summary reads one kind of record.
struct KindTables {
    table: &'static str,
    severity_table: &'static str,
    severity_column: &'static str,
    state_table: &'static str,
    state_column: &'static str,
    /// What a private one is called beside its number: "Incident", "Alert" or "Episode".
    label: &'static str,
    /// `incidentNumber`/`incidentNumberWithPrefix`.
    number_columns: (&'static str, &'static str),
    label_table: &'static str,
    record_column: &'static str,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    timeline_table: Option<(&'static str, &'static str)>,
    /// Where a record opens in the Dashboard, after the project.
    path: &'static str,
    /// The condition checks of its own fields:
    /// title, description, severity, state, labels, owners.
    check_ons: [&'static str; 6],
}

fn tables_of(kind: SummaryKind) -> KindTables {
    match kind {
        SummaryKind::Incident => KindTables {
            table: "Incident",
            severity_table: "IncidentSeverity",
            severity_column: "incidentSeverityId",
            state_table: "IncidentState",
            state_column: "currentIncidentStateId",
            label: "Incident",
            number_columns: ("incidentNumber", "incidentNumberWithPrefix"),
            label_table: "IncidentLabel",
            record_column: "incidentId",
            owner_user_table: "IncidentOwnerUser",
            owner_team_table: "IncidentOwnerTeam",
            timeline_table: Some(("IncidentStateTimeline", "incidentStateId")),
            path: "incidents",
            check_ons: [
                "Incident Title",
                "Incident Description",
                "Incident Severity",
                "Incident State",
                "Incident Labels",
                "Incident Owner",
            ],
        },
        SummaryKind::Alert => KindTables {
            table: "Alert",
            severity_table: "AlertSeverity",
            severity_column: "alertSeverityId",
            state_table: "AlertState",
            state_column: "currentAlertStateId",
            label: "Alert",
            number_columns: ("alertNumber", "alertNumberWithPrefix"),
            label_table: "AlertLabel",
            record_column: "alertId",
            owner_user_table: "AlertOwnerUser",
            owner_team_table: "AlertOwnerTeam",
            timeline_table: Some(("AlertStateTimeline", "alertStateId")),
            path: "alerts",
            check_ons: [
                "Alert Title",
                "Alert Description",
                "Alert Severity",
                "Alert State",
                "Alert Labels",
                "Alert Owner",
            ],
        },
        SummaryKind::IncidentEpisode => KindTables {
            table: "IncidentEpisode",
            severity_table: "IncidentSeverity",
            severity_column: "incidentSeverityId",
            state_table: "IncidentState",
            state_column: "currentIncidentStateId",
            label: "Episode",
            number_columns: ("episodeNumber", "episodeNumberWithPrefix"),
            label_table: "IncidentEpisodeLabel",
            record_column: "incidentEpisodeId",
            owner_user_table: "IncidentEpisodeOwnerUser",
            owner_team_table: "IncidentEpisodeOwnerTeam",
            timeline_table: None,
            path: "incidents/episodes",
            check_ons: [
                "Incident Episode Title",
                "Incident Episode Description",
                "Incident Episode Severity",
                "Incident Episode State",
                "Incident Episode Labels",
                "Incident Episode Owner",
            ],
        },
        SummaryKind::AlertEpisode => KindTables {
            table: "AlertEpisode",
            severity_table: "AlertSeverity",
            severity_column: "alertSeverityId",
            state_table: "AlertState",
            state_column: "currentAlertStateId",
            label: "Episode",
            number_columns: ("episodeNumber", "episodeNumberWithPrefix"),
            label_table: "AlertEpisodeLabel",
            record_column: "alertEpisodeId",
            owner_user_table: "AlertEpisodeOwnerUser",
            owner_team_table: "AlertEpisodeOwnerTeam",
            timeline_table: None,
            path: "alerts/episodes",
            check_ons: [
                "Alert Episode Title",
                "Alert Episode Description",
                "Alert Episode Severity",
                "Alert Episode State",
                "Alert Episode Labels",
                "Alert Episode Owner",
            ],
        },
    }
}

/// A record of the window.
#[derive(Debug, Clone)]
struct WindowRecord {
    id: Uuid,
    title: String,
    description: String,
    number: Option<i64>,
    number_with_prefix: Option<String>,
    is_private: bool,
    severity_id: Option<Uuid>,
    severity_name: Option<String>,
    state_id: Option<Uuid>,
    state_name: Option<String>,
    created_at: DateTime<Utc>,
    declared_at: Option<DateTime<Utc>>,
    resolved_at: Option<DateTime<Utc>>,
    monitor_id: Option<Uuid>,
}

/// When a record was first acknowledged and resolved, and by whom
/// (`SummaryTimelineData`).
#[derive(Debug, Clone, Default)]
struct Timeline {
    ack_by: Option<String>,
    ack_at: Option<DateTime<Utc>>,
    resolved_by: Option<String>,
    resolved_at: Option<DateTime<Utc>>,
    declared_at: Option<DateTime<Utc>>,
}

/// A window's counts and the records it lists (`WorkspaceSummaryWindowTally`).
#[derive(Debug, Default)]
struct Tally {
    total: u64,
    resolved: u64,
    by_severity: Vec<(String, u64)>,
    by_state: Vec<(String, u64)>,
    listed: Vec<(WindowRecord, Option<Timeline>)>,
    ack_minutes: i64,
    ack_count: u64,
    resolve_minutes: i64,
    resolve_count: u64,
    resources: Vec<affected_resources::LinkedAffectedResource>,
    resources_seen: HashSet<(affected_resources::LinkedAffectedResourceType, Uuid)>,
}

fn bump(counts: &mut Vec<(String, u64)>, name: &str) {
    match counts.iter_mut().find(|(n, _)| n == name) {
        Some((_, count)) => *count += 1,
        None => counts.push((name.to_string(), 1)),
    }
}

impl Tally {
    fn add(
        &mut self,
        record: WindowRecord,
        is_resolved: bool,
        timeline: Option<Timeline>,
        minutes_to_resolve: Option<i64>,
    ) {
        self.total += 1;
        if is_resolved {
            self.resolved += 1;
        }
        bump(
            &mut self.by_severity,
            record.severity_name.as_deref().unwrap_or("Unknown"),
        );
        bump(
            &mut self.by_state,
            record.state_name.as_deref().unwrap_or("Unknown"),
        );
        if let Some(declared_at) = timeline.as_ref().and_then(|t| t.declared_at) {
            let timeline = timeline.as_ref();
            if let Some(ack_at) = timeline.and_then(|t| t.ack_at.or(t.resolved_at)) {
                self.ack_minutes += minutes_between(declared_at, ack_at);
                self.ack_count += 1;
            }
            if let Some(resolved_at) = timeline.and_then(|t| t.resolved_at) {
                self.resolve_minutes += minutes_between(declared_at, resolved_at);
                self.resolve_count += 1;
            }
        }
        if let Some(minutes) = minutes_to_resolve {
            self.resolve_minutes += minutes;
            self.resolve_count += 1;
        }
        if self.listed.len() < SUMMARY_LIST_LIMIT {
            self.listed.push((record, timeline));
        }
    }

    /// The mean time to acknowledge, or to resolve, in whole minutes, and over how many
    /// records (`average`).
    fn average(&self, ack: bool) -> (i64, u64) {
        let (minutes, count) = if ack {
            (self.ack_minutes, self.ack_count)
        } else {
            (self.resolve_minutes, self.resolve_count)
        };
        if count == 0 {
            (0, 0)
        } else {
            // JavaScript's Math.round: half up.
            let mean = minutes as f64 / count as f64;
            ((mean + 0.5).floor() as i64, count)
        }
    }

    fn not_listed(&self) -> u64 {
        self.total.saturating_sub(self.listed.len() as u64)
    }

    fn add_resources(&mut self, resources: Vec<affected_resources::LinkedAffectedResource>) {
        for resource in resources {
            if self
                .resources_seen
                .insert((resource.resource_type, resource.id))
            {
                self.resources.push(resource);
            }
        }
    }
}

/// What a condition asks (`ConditionType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// Nothing yet: the condition is passed over.
    Nothing,
    /// Something this server does not know: it never holds.
    Unknown,
    /// A comparison.
    Condition(ConditionType),
}

/// A condition's type, as Node writes it.
fn condition_type(value: Option<&str>) -> Asked {
    Asked::Condition(match value.unwrap_or_default() {
        "" => return Asked::Nothing,
        "Equal To" => ConditionType::EqualTo,
        "Not Equal To" => ConditionType::NotEqualTo,
        "Greater Than" => ConditionType::GreaterThan,
        "Less Than" => ConditionType::LessThan,
        "Greater Than Or Equal To" => ConditionType::GreaterThanOrEqualTo,
        "Less Than Or Equal To" => ConditionType::LessThanOrEqualTo,
        "Contains" => ConditionType::Contains,
        "Contains Any" => ConditionType::ContainsAny,
        "Contains All" => ConditionType::ContainsAll,
        "Not Contains" => ConditionType::NotContains,
        "Starts With" => ConditionType::StartsWith,
        "Ends With" => ConditionType::EndsWith,
        "Is Empty" => ConditionType::IsEmpty,
        "Is Not Empty" => ConditionType::IsNotEmpty,
        "True" => ConditionType::True,
        "False" => ConditionType::False,
        _ => return Asked::Unknown,
    })
}

/// A condition's value, as the rule editor keeps it: one text, or a list.
fn condition_value(value: Option<&Value>) -> Option<ConditionValue> {
    match value? {
        Value::String(text) => Some(ConditionValue::Text(text.clone())),
        Value::Array(values) => Some(ConditionValue::List(
            values
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("value").and_then(Value::as_str))
                        .or_else(|| v.get("_id").and_then(Value::as_str))
                        .map(str::to_string)
                })
                .collect(),
        )),
        Value::Number(number) => Some(ConditionValue::Text(number.to_string())),
        Value::Bool(flag) => Some(ConditionValue::Text(flag.to_string())),
        _ => None,
    }
}

/// A summary's filters (`filters`, `filterCondition`).
#[derive(Debug, Clone, Default)]
pub struct SummaryFilters {
    conditions: Vec<(String, Asked, Option<ConditionValue>)>,
    /// Every condition holds (`All`), or - as for a summary that does not say - any does.
    match_all: bool,
}

impl SummaryFilters {
    /// The filters a summary keeps: each `{ checkOn, conditionType, value }`.
    pub fn read(filters: Option<&Value>, filter_condition: Option<&str>) -> Self {
        let conditions = filters
            .and_then(Value::as_array)
            .map(|filters| {
                filters
                    .iter()
                    .filter_map(|filter| {
                        let check_on = filter.get("checkOn").and_then(Value::as_str)?;
                        Some((
                            check_on.to_string(),
                            condition_type(filter.get("conditionType").and_then(Value::as_str)),
                            condition_value(filter.get("value")),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            conditions,
            match_all: filter_condition == Some("All"),
        }
    }

    fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    fn checks(&self, check_on: &str) -> bool {
        self.conditions.iter().any(|(c, _, _)| c == check_on)
    }

    /// Whether a record's values match (`isRuleMatching`): every condition, or any. One on a
    /// field the record does not have never holds.
    fn matches(&self, values: &HashMap<&str, ConditionValue>) -> bool {
        if self.conditions.is_empty() {
            return true;
        }
        let mut asked = self
            .conditions
            .iter()
            .filter(|(_, asked, _)| *asked != Asked::Nothing)
            .map(|(check_on, asked, value)| match asked {
                Asked::Condition(condition) => does_condition_value_match(
                    values.get(check_on.as_str()),
                    *condition,
                    value.as_ref(),
                ),
                _ => false,
            });
        if self.match_all {
            asked.all(|holds| holds)
        } else {
            asked.any(|holds| holds)
        }
    }
}

/// Ids of each record's rows in a join table, by the record (`readIds`).
async fn ids_by_record(
    pool: &PgPool,
    table: &str,
    record_column: &str,
    id_column: &str,
    record_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<String>>, sqlx::Error> {
    let mut by_record: HashMap<Uuid, Vec<String>> = HashMap::new();
    if record_ids.is_empty() {
        return Ok(by_record);
    }
    let sql = format!(
        r#"SELECT "{record_column}" AS record_id, "{id_column}" AS id FROM "{table}"
           WHERE "{record_column}" = ANY($1)"#
    );
    for row in sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_ids)
        .fetch_all(pool)
        .await?
    {
        let record: Uuid = row.try_get("record_id")?;
        let id: Uuid = row.try_get("id")?;
        let ids = by_record.entry(record).or_default();
        let id = id.to_string();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(by_record)
}

/// Owner users and teams of each record, as recorded (`getOwnerIdsByRecord`).
async fn owners_by_record(
    pool: &PgPool,
    tables: &KindTables,
    record_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<String>>, sqlx::Error> {
    let mut owners: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (table, column) in [
        (tables.owner_user_table, "userId"),
        (tables.owner_team_table, "teamId"),
    ] {
        let sql = format!(
            r#"SELECT "{record}" AS record_id, "{column}" AS id FROM "{table}"
               WHERE "{record}" = ANY($1) AND "deletedAt" IS NULL"#,
            record = tables.record_column
        );
        for row in sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(record_ids)
            .fetch_all(pool)
            .await?
        {
            let record: Uuid = row.try_get("record_id")?;
            let id: Option<Uuid> = row.try_get("id")?;
            if let Some(id) = id {
                let list = owners.entry(record).or_default();
                let id = id.to_string();
                if !list.contains(&id) {
                    list.push(id);
                }
            }
        }
    }
    Ok(owners)
}

/// One page of the window, newest first, from `before` back to `from`
/// (`forEachPageOfWindow`).
async fn read_page(
    pool: &PgPool,
    tables: &KindTables,
    project_id: Uuid,
    from: DateTime<Utc>,
    before: Option<(DateTime<Utc>, Uuid)>,
) -> Result<Vec<WindowRecord>, sqlx::Error> {
    let (number, with_prefix) = tables.number_columns;
    let declared = if tables.table == "Incident" {
        r#"r."declaredAt" AS declared_at,"#
    } else {
        "NULL::timestamptz AS declared_at,"
    };
    let resolved = if tables.timeline_table.is_none() {
        r#"r."resolvedAt" AS resolved_at,"#
    } else {
        "NULL::timestamptz AS resolved_at,"
    };
    let monitor = if tables.table == "Alert" {
        r#"r."monitorId" AS monitor_id"#
    } else {
        "NULL::uuid AS monitor_id"
    };
    let sql = format!(
        r#"SELECT r."_id", r."title", r."description", r."createdAt",
                  r."{number}" AS number, r."{with_prefix}" AS number_with_prefix,
                  COALESCE(r."isPrivate", FALSE) AS is_private, {declared} {resolved} {monitor},
                  r."{sev}" AS severity_id, sev."name" AS severity_name,
                  r."{state}" AS state_id, st."name" AS state_name
           FROM "{table}" r
           LEFT JOIN "{sev_table}" sev ON sev."_id" = r."{sev}"
           LEFT JOIN "{state_table}" st ON st."_id" = r."{state}"
           WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND r."createdAt" >= $2
             AND ($3::timestamptz IS NULL OR r."createdAt" < $3 OR (r."createdAt" = $3 AND r."_id" > $4))
           ORDER BY r."createdAt" DESC, r."_id" ASC
           LIMIT $5"#,
        table = tables.table,
        sev = tables.severity_column,
        sev_table = tables.severity_table,
        state = tables.state_column,
        state_table = tables.state_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(from)
        .bind(before.map(|(at, _)| at))
        .bind(before.map(|(_, id)| id))
        .bind(WINDOW_PAGE_SIZE)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(WindowRecord {
                id: row.try_get("_id")?,
                title: row
                    .try_get::<Option<String>, _>("title")?
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")?
                    .unwrap_or_default(),
                number: row.try_get::<Option<i32>, _>("number")?.map(i64::from),
                number_with_prefix: row.try_get("number_with_prefix")?,
                is_private: row.try_get("is_private")?,
                severity_id: row.try_get("severity_id")?,
                severity_name: row.try_get("severity_name")?,
                state_id: row.try_get("state_id")?,
                state_name: row.try_get("state_name")?,
                created_at: row.try_get("createdAt")?,
                declared_at: row.try_get("declared_at")?,
                resolved_at: row.try_get("resolved_at")?,
                monitor_id: row.try_get("monitor_id")?,
            })
        })
        .collect()
}

/// When each record's first acknowledged state started, and its first resolved one, and who
/// entered them; with when the record was declared or created. As in its metrics, a state counts
/// from when it started, whenever it was entered.
async fn timelines(
    pool: &PgPool,
    tables: &KindTables,
    project_id: Uuid,
    records: &[&WindowRecord],
    rules: &StateRules,
) -> Result<HashMap<Uuid, Timeline>, sqlx::Error> {
    let mut by_record: HashMap<Uuid, Timeline> = HashMap::new();
    let Some((timeline_table, state_column)) = tables.timeline_table else {
        return Ok(by_record);
    };
    let ids: Vec<Uuid> = records.iter().map(|r| r.id).collect();
    let sql = format!(
        r#"SELECT t."{record}" AS record_id, t."{state_column}" AS state_id,
                  COALESCE(t."startsAt", t."createdAt") AS started_at,
                  u."name" AS user_name, u."email" AS user_email
           FROM "{timeline_table}" t
           LEFT JOIN "User" u ON u."_id" = t."createdByUserId"
           WHERE t."projectId" = $1 AND t."{record}" = ANY($2) AND t."deletedAt" IS NULL
           ORDER BY started_at ASC, t."_id" ASC"#,
        record = tables.record_column
    );
    for row in sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&ids)
        .fetch_all(pool)
        .await?
    {
        let record: Uuid = row.try_get("record_id")?;
        let state_id: Option<Uuid> = row.try_get("state_id")?;
        let at: DateTime<Utc> = row.try_get("started_at")?;
        let name: Option<String> = row.try_get("user_name")?;
        let email: Option<String> = row.try_get("user_email")?;
        let who = name
            .filter(|n| !n.is_empty())
            .or(email.filter(|e| !e.is_empty()))
            .unwrap_or_else(|| "System".to_string());
        let timeline = by_record.entry(record).or_default();
        if rules.is_acknowledged(state_id) && timeline.ack_at.is_none() {
            timeline.ack_by = Some(who.clone());
            timeline.ack_at = Some(at);
        }
        if rules.is_resolved(state_id) && timeline.resolved_at.is_none() {
            timeline.resolved_by = Some(who);
            timeline.resolved_at = Some(at);
        }
    }
    for record in records {
        by_record.entry(record.id).or_default().declared_at =
            Some(record.declared_at.unwrap_or(record.created_at));
    }
    Ok(by_record)
}

/// The labels of each monitor, by the monitor (`getLabelIdsOfMonitors`).
async fn monitor_labels(
    pool: &PgPool,
    monitor_ids: &[Uuid],
    known: &mut HashMap<Uuid, Vec<String>>,
) -> Result<(), sqlx::Error> {
    let unread: Vec<Uuid> = monitor_ids
        .iter()
        .copied()
        .filter(|id| !known.contains_key(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if unread.is_empty() {
        return Ok(());
    }
    let read = ids_by_record(pool, "MonitorLabel", "monitorId", "labelId", &unread).await?;
    for id in unread {
        known.insert(id, read.get(&id).cloned().unwrap_or_default());
    }
    Ok(())
}

/// What the summary is built from: its project, what it includes, its
/// filters, its window and its clock.
#[derive(Debug)]
pub struct SummaryContent<'a> {
    pub kind: SummaryKind,
    pub project_id: Uuid,
    pub items: &'a [String],
    pub filters: &'a SummaryFilters,
    pub from: DateTime<Utc>,
    pub zone: Tz,
    /// The Dashboard's address, `<protocol>://<host>/dashboard`.
    pub dashboard_url: &'a str,
}

/// The blocks of one kind of record (`buildIncidentBlocks` and its kin).
async fn kind_blocks(
    pool: &PgPool,
    content: &SummaryContent<'_>,
    blocks: &mut Vec<PostBlock>,
) -> Result<(), sqlx::Error> {
    let kind = content.kind;
    let tables = tables_of(kind);
    let items = content.items;
    let is_episode = matches!(
        kind,
        SummaryKind::IncidentEpisode | SummaryKind::AlertEpisode
    );
    let rules = StateRules::read(pool, tables.state_table, content.project_id).await?;
    let need_resources = !is_episode && has(items, items::RESOURCES_AFFECTED);
    let mut tally =
        collect_kind_tally(pool, content, &tables, &rules, is_episode, need_resources).await?;

    let noun = match kind {
        SummaryKind::Incident => "incident",
        SummaryKind::Alert => "alert",
        SummaryKind::IncidentEpisode | SummaryKind::AlertEpisode => "episode",
    };
    let md =
        |literals: &[&str], values: &[MarkdownArg<'_>]| FeedMarkdown::template(literals, values);

    if has(items, items::TOTAL_COUNT) {
        let total = tally.total.to_string();
        let open = (tally.total - tally.resolved).to_string();
        let resolved = tally.resolved.to_string();
        let counted = plural_word(tally.total, noun);
        let line = md(
            &["", " ", " ", "  ·  ", " ", "  ·  ", " ", ""],
            &[
                MarkdownArg::Markdown(&bold("Total:")),
                MarkdownArg::Text(&total),
                MarkdownArg::Text(&counted),
                MarkdownArg::Markdown(&bold("Open:")),
                MarkdownArg::Text(&open),
                MarkdownArg::Markdown(&bold("Resolved:")),
                MarkdownArg::Text(&resolved),
            ],
        );
        blocks.push(PostBlock::Markdown(line.into_string()));
    }
    for (item, title, counts) in [
        (
            items::SEVERITY_BREAKDOWN,
            "By Severity:",
            &tally.by_severity,
        ),
        (items::STATE_BREAKDOWN, "By State:", &tally.by_state),
    ] {
        if !has(items, item) || counts.is_empty() {
            continue;
        }
        let parts: Vec<MarkdownText> = counts
            .iter()
            .map(|(name, count)| {
                let count = count.to_string();
                md(
                    &["", ": ", ""],
                    &[
                        MarkdownArg::Text(name),
                        MarkdownArg::Markdown(&bold(&count)),
                    ],
                )
            })
            .collect();
        let joined = join(&parts, "  ·  ");
        let line = md(
            &["", "  ", ""],
            &[
                MarkdownArg::Markdown(&bold(title)),
                MarkdownArg::Markdown(&joined),
            ],
        );
        blocks.push(PostBlock::Markdown(line.into_string()));
    }
    let records_word = match kind {
        SummaryKind::Incident => "incidents",
        SummaryKind::Alert => "alerts",
        _ => "episodes",
    };
    if !is_episode && has(items, items::TIME_TO_ACKNOWLEDGE) {
        let (avg, count) = tally.average(true);
        blocks.push(PostBlock::Markdown(mean_line(
            "MTTA (Mean Time to Acknowledge):",
            avg,
            count,
            "acknowledged",
            &format!("No {records_word} acknowledged"),
        )));
    }
    if has(items, items::TIME_TO_RESOLVE) {
        let (avg, count) = tally.average(false);
        blocks.push(PostBlock::Markdown(mean_line(
            "MTTR (Mean Time to Resolve):",
            avg,
            count,
            "resolved",
            &format!("No {records_word} resolved"),
        )));
    }
    if need_resources {
        tally.resources.sort_by_key(|r| r.resource_type as u8);
        let names = affected_resources::names(&tally.resources, None);
        if !names.is_empty() {
            let title = format!("Resources Affected ({}):", names.len());
            let name_args: Vec<MarkdownArg<'_>> =
                names.iter().map(|n| MarkdownArg::Text(n)).collect();
            let joined = FeedMarkdown::join(&name_args, ", ");
            let line = md(
                &["", "  ", ""],
                &[
                    MarkdownArg::Markdown(&bold(&title)),
                    MarkdownArg::Markdown(&joined),
                ],
            );
            blocks.push(PostBlock::Markdown(line.into_string()));
        }
    }

    if has(items, items::LIST_WITH_LINKS) {
        append_kind_list_blocks(content, &tables, &rules, &tally, is_episode, blocks);
    }
    Ok(())
}

fn plural_word(count: u64, word: &str) -> String {
    if count == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

async fn collect_kind_tally(
    pool: &PgPool,
    content: &SummaryContent<'_>,
    tables: &KindTables,
    rules: &StateRules,
    is_episode: bool,
    need_resources: bool,
) -> Result<Tally, sqlx::Error> {
    let kind = content.kind;
    let items = content.items;
    let need_timeline = !is_episode
        && [
            items::WHO_ACKNOWLEDGED,
            items::WHO_RESOLVED,
            items::TIME_TO_ACKNOWLEDGE,
            items::TIME_TO_RESOLVE,
        ]
        .iter()
        .any(|item| has(items, item));
    let [title_on, description_on, severity_on, state_on, labels_on, owners_on] = tables.check_ons;
    let filters = content.filters;
    let needs_labels = filters.checks(labels_on);
    let needs_owners = filters.checks(owners_on);
    let needs_monitors =
        !is_episode && (filters.checks("Monitors") || filters.checks("Monitor Labels"));
    let needs_monitor_labels = !is_episode && filters.checks("Monitor Labels");

    let mut tally = Tally::default();
    let mut known_monitor_labels: HashMap<Uuid, Vec<String>> = HashMap::new();
    let mut before: Option<(DateTime<Utc>, Uuid)> = None;
    loop {
        let page = read_page(pool, tables, content.project_id, content.from, before).await?;
        let Some(last) = page.last() else {
            break;
        };
        before = Some((last.created_at, last.id));
        let page_len = page.len();
        let ids: Vec<Uuid> = page.iter().map(|r| r.id).collect();

        let kept: Vec<WindowRecord> = if filters.is_empty() {
            page
        } else {
            let labels = if needs_labels {
                ids_by_record(
                    pool,
                    tables.label_table,
                    tables.record_column,
                    "labelId",
                    &ids,
                )
                .await?
            } else {
                HashMap::new()
            };
            let owners = if needs_owners {
                owners_by_record(pool, tables, &ids).await?
            } else {
                HashMap::new()
            };
            let monitors: HashMap<Uuid, Vec<String>> =
                if needs_monitors && kind == SummaryKind::Incident {
                    ids_by_record(pool, "IncidentMonitor", "incidentId", "monitorId", &ids).await?
                } else {
                    page.iter()
                        .filter_map(|r| r.monitor_id.map(|m| (r.id, vec![m.to_string()])))
                        .collect()
                };
            if needs_monitor_labels {
                let monitor_ids: Vec<Uuid> = monitors
                    .values()
                    .flatten()
                    .filter_map(|m| Uuid::parse_str(m).ok())
                    .collect();
                monitor_labels(pool, &monitor_ids, &mut known_monitor_labels).await?;
            }
            page.into_iter()
                .filter(|record| {
                    let mut values: HashMap<&str, ConditionValue> = HashMap::new();
                    values.insert(title_on, ConditionValue::Text(record.title.clone()));
                    values.insert(
                        description_on,
                        ConditionValue::Text(record.description.clone()),
                    );
                    values.insert(
                        severity_on,
                        ConditionValue::Text(
                            record
                                .severity_id
                                .map(|id| id.to_string())
                                .unwrap_or_default(),
                        ),
                    );
                    values.insert(
                        state_on,
                        ConditionValue::Text(
                            record.state_id.map(|id| id.to_string()).unwrap_or_default(),
                        ),
                    );
                    values.insert(
                        labels_on,
                        ConditionValue::List(labels.get(&record.id).cloned().unwrap_or_default()),
                    );
                    if !is_episode {
                        values.insert(
                            "Monitors",
                            ConditionValue::List(
                                monitors.get(&record.id).cloned().unwrap_or_default(),
                            ),
                        );
                    }
                    if needs_owners {
                        values.insert(
                            owners_on,
                            ConditionValue::List(
                                owners.get(&record.id).cloned().unwrap_or_default(),
                            ),
                        );
                    }
                    if needs_monitor_labels {
                        let mut label_ids: Vec<String> = Vec::new();
                        for monitor in monitors.get(&record.id).into_iter().flatten() {
                            let Ok(monitor) = Uuid::parse_str(monitor) else {
                                continue;
                            };
                            for label in known_monitor_labels.get(&monitor).into_iter().flatten() {
                                if !label_ids.contains(label) {
                                    label_ids.push(label.clone());
                                }
                            }
                        }
                        values.insert("Monitor Labels", ConditionValue::List(label_ids));
                    }
                    filters.matches(&values)
                })
                .collect()
        };

        let timelines = if need_timeline && !kept.is_empty() {
            let refs: Vec<&WindowRecord> = kept.iter().collect();
            timelines(pool, tables, content.project_id, &refs, rules).await?
        } else {
            HashMap::new()
        };
        // What a private record is about is told to nobody who may not read it.
        let kept_ids: Vec<Uuid> = kept
            .iter()
            .filter(|record| need_resources && !record.is_private)
            .map(|record| record.id)
            .collect();
        if !kept_ids.is_empty() {
            let resources = if kind == SummaryKind::Incident {
                affected_resources::read_for_incidents(pool, content.project_id, &kept_ids).await?
            } else {
                affected_resources::read_for_alerts(pool, content.project_id, &kept_ids).await?
            };
            tally.add_resources(resources);
        }
        for record in kept {
            let is_resolved = rules.is_resolved(record.state_id);
            let timeline = timelines.get(&record.id).cloned();
            let minutes_to_resolve = if is_episode {
                record
                    .resolved_at
                    .map(|at| minutes_between(record.created_at, at))
            } else {
                None
            };
            tally.add(record, is_resolved, timeline, minutes_to_resolve);
        }
        if (page_len as i64) < WINDOW_PAGE_SIZE {
            break;
        }
    }
    Ok(tally)
}

fn append_kind_list_blocks(
    content: &SummaryContent<'_>,
    tables: &KindTables,
    rules: &StateRules,
    tally: &Tally,
    is_episode: bool,
    blocks: &mut Vec<PostBlock>,
) {
    let kind = content.kind;
    let items = content.items;
    let md =
        |literals: &[&str], values: &[MarkdownArg<'_>]| FeedMarkdown::template(literals, values);

    blocks.push(PostBlock::Divider);
    if tally.total == 0 {
        let none = match kind {
            SummaryKind::Incident => "_No incidents reported in this period._",
            SummaryKind::Alert => "_No alerts reported in this period._",
            SummaryKind::IncidentEpisode => "_No incident episodes in this period._",
            SummaryKind::AlertEpisode => "_No alert episodes in this period._",
        };
        blocks.push(PostBlock::Markdown(none.to_string()));
        return;
    }
    let dashboard = content.dashboard_url.trim_end_matches('/');
    for (record, timeline) in &tally.listed {
        let url = format!(
            "{dashboard}/{}/{}/{}",
            content.project_id, tables.path, record.id
        );
        // A channel's members may not be allowed to read a private record: it is listed by its
        // number, and its page tells the rest to whoever may.
        let told = ToldRecord::numbered(
            tables.label,
            record.number_with_prefix.as_deref(),
            record.number,
            record.is_private,
        );
        if let Some((number, note)) = told.listed() {
            let line = md(
                &["", &format!(" {note}")],
                &[MarkdownArg::Markdown(&bold_markdown(&link(&url, &number)))],
            );
            blocks.push(PostBlock::Markdown(line.into_string()));
            continue;
        }
        let text = if is_episode {
            if record.title.is_empty() {
                "Untitled Episode".to_string()
            } else {
                record.title.clone()
            }
        } else {
            let display = record
                .number_with_prefix
                .clone()
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| {
                    format!(
                        "#{}",
                        record.number.map(|n| n.to_string()).unwrap_or_default()
                    )
                });
            let title = if record.title.is_empty() {
                "Untitled"
            } else {
                record.title.as_str()
            };
            format!("{display} — {title}")
        };
        let mut lines: Vec<MarkdownText> = vec![bold_markdown(&link(&url, &text))];
        let mut meta: Vec<MarkdownText> = Vec::new();
        if let Some(name) = record.severity_name.as_deref().filter(|n| !n.is_empty()) {
            meta.push(md(
                &["Severity: ", ""],
                &[MarkdownArg::Markdown(&bold(name))],
            ));
        }
        if let Some(name) = record.state_name.as_deref().filter(|n| !n.is_empty()) {
            meta.push(md(&["State: ", ""], &[MarkdownArg::Markdown(&bold(name))]));
        }
        match kind {
            SummaryKind::Incident => {
                if let Some(at) = record.declared_at {
                    let day = format_date(at, content.zone);
                    meta.push(md(&["Declared: ", ""], &[MarkdownArg::Text(&day)]));
                }
            }
            _ => {
                let day = format_date(record.created_at, content.zone);
                meta.push(md(&["Created: ", ""], &[MarkdownArg::Text(&day)]));
            }
        }
        if is_episode {
            if let Some(resolved_at) = record.resolved_at {
                let took = format_duration(minutes_between(record.created_at, resolved_at));
                meta.push(md(
                    &["Resolved in ", ""],
                    &[MarkdownArg::Markdown(&bold(&took))],
                ));
            }
        }
        if !meta.is_empty() {
            lines.push(join(&meta, "  ·  "));
        }
        if !is_episode {
            let started_at = timeline
                .as_ref()
                .and_then(|t| t.declared_at)
                .unwrap_or(record.created_at);
            let ack_resolve = ack_resolve_line(
                items,
                timeline.as_ref(),
                started_at,
                rules.is_resolved(record.state_id),
            );
            if !ack_resolve.is_empty() {
                lines.push(join(&ack_resolve, "  ·  "));
            }
        }
        blocks.push(PostBlock::Markdown(join(&lines, "\n").into_string()));
    }
    let not_listed = tally.not_listed();
    if not_listed > 0 {
        let list_noun = match kind {
            SummaryKind::Incident => "incident",
            SummaryKind::Alert => "alert",
            SummaryKind::IncidentEpisode => "incident episode",
            SummaryKind::AlertEpisode => "alert episode",
        };
        let more = not_listed.to_string();
        let nouns = plural_word(not_listed, list_noun);
        let list_path = match kind {
            SummaryKind::Incident => "incidents",
            SummaryKind::Alert => "alerts",
            SummaryKind::IncidentEpisode => "incidents/episodes",
            SummaryKind::AlertEpisode => "alerts/episodes",
        };
        let list_url = format!("{dashboard}/{}/{list_path}", content.project_id);
        let view_all = format!("View all {list_noun}s");
        let line = md(
            &["_And ", " more ", " in this period._  ", ""],
            &[
                MarkdownArg::Text(&more),
                MarkdownArg::Text(&nouns),
                MarkdownArg::Markdown(&link(&list_url, &view_all)),
            ],
        );
        blocks.push(PostBlock::Markdown(line.into_string()));
    }
}

/// "MTTA (Mean Time to Acknowledge):  **2h 5m**  _(3 acknowledged)_".
fn mean_line(title: &str, avg: i64, count: u64, done: &str, none: &str) -> String {
    let md =
        |literals: &[&str], values: &[MarkdownArg<'_>]| FeedMarkdown::template(literals, values);
    if count > 0 {
        let took = format_duration(avg);
        let count = count.to_string();
        md(
            &["", "  ", "  _(", " ", ")_"],
            &[
                MarkdownArg::Markdown(&bold(title)),
                MarkdownArg::Markdown(&bold(&took)),
                MarkdownArg::Text(&count),
                MarkdownArg::Text(done),
            ],
        )
        .into_string()
    } else {
        md(
            &["", "  _", "_"],
            &[MarkdownArg::Markdown(&bold(title)), MarkdownArg::Text(none)],
        )
        .into_string()
    }
}

/// Who acknowledged and resolved a listed incident or alert, and how soon
/// (`getAckResolveLine`).
fn ack_resolve_line(
    items: &[String],
    timeline: Option<&Timeline>,
    started_at: DateTime<Utc>,
    is_resolved: bool,
) -> Vec<MarkdownText> {
    let md =
        |literals: &[&str], values: &[MarkdownArg<'_>]| FeedMarkdown::template(literals, values);
    let mut parts = Vec::new();
    let by_in = |label: &str, who: &str, at: DateTime<Utc>| {
        let took = format_duration(minutes_between(started_at, at));
        md(
            &[label, " in ", ""],
            &[MarkdownArg::Markdown(&bold(who)), MarkdownArg::Text(&took)],
        )
    };
    if has(items, items::WHO_ACKNOWLEDGED) {
        match timeline {
            Some(Timeline {
                ack_by: Some(who),
                ack_at: Some(at),
                ..
            }) => parts.push(by_in("Ack: ", who, *at)),
            Some(Timeline {
                resolved_by: Some(who),
                resolved_at: Some(at),
                ..
            }) => {
                parts.push(by_in("Ack: ", who, *at));
            }
            _ => parts.push(md(&["_Not yet acknowledged_"], &[])),
        }
    }
    if has(items, items::WHO_RESOLVED) {
        match timeline {
            Some(Timeline {
                resolved_by: Some(who),
                resolved_at: Some(at),
                ..
            }) => {
                parts.push(by_in("Resolved: ", who, *at));
            }
            _ if !is_resolved => parts.push(md(&["_Not yet resolved_"], &[])),
            _ => {}
        }
    }
    parts
}

/// The whole message (`buildSummaryMessageBlocks`): its title and period,
/// the kind's blocks, and who sent it.
pub async fn build_summary_blocks(
    pool: &PgPool,
    content: &SummaryContent<'_>,
    days: i64,
    now: DateTime<Utc>,
    summary_name: &str,
) -> Result<Vec<PostBlock>, sqlx::Error> {
    let from_day = format_date(content.from, content.zone);
    let to_day = format_date(now, content.zone);
    let md =
        |literals: &[&str], values: &[MarkdownArg<'_>]| FeedMarkdown::template(literals, values);
    let mut blocks = vec![PostBlock::Header(format!(
        "{} Summary — {from_day} to {to_day}",
        content.kind.as_str()
    ))];
    let days_text = days.to_string();
    let period = md(
        &["_Reporting period: ", " day", "_"],
        &[
            MarkdownArg::Markdown(&bold(&days_text)),
            MarkdownArg::Markdown(&md(&[if days != 1 { "s" } else { "" }], &[])),
        ],
    );
    blocks.push(PostBlock::Markdown(period.into_string()));
    blocks.push(PostBlock::Divider);
    kind_blocks(pool, content, &mut blocks).await?;
    blocks.push(PostBlock::Divider);
    let name = if summary_name.is_empty() {
        "Untitled"
    } else {
        summary_name
    };
    let footer = md(
        &["_Sent by OneUptime  •  ", "_"],
        &[MarkdownArg::Text(name)],
    );
    blocks.push(PostBlock::Markdown(footer.into_string()));
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn durations_read_as_days_hours_and_minutes() {
        assert_eq!(format_duration(0), "< 1m");
        assert_eq!(format_duration(5), "5m");
        assert_eq!(format_duration(120), "2h");
        assert_eq!(format_duration(1_500), "1d 1h");
        assert_eq!(format_duration(1_441), "1d 1m");
    }

    #[test]
    fn conditions_hold_all_or_any_and_one_of_no_kind_is_passed_over() {
        let filters = json!([
            { "checkOn": "Incident Title", "conditionType": "Contains", "value": "api" },
            { "checkOn": "Incident Labels", "conditionType": "Contains Any", "value": ["l1"] },
            { "checkOn": "Incident State", "value": ["s1"] }
        ]);
        let values = |title: &str, labels: &[&str]| {
            HashMap::from([
                ("Incident Title", ConditionValue::Text(title.to_string())),
                (
                    "Incident Labels",
                    ConditionValue::List(labels.iter().map(|label| label.to_string()).collect()),
                ),
            ])
        };
        let all = SummaryFilters::read(Some(&filters), Some("All"));
        assert!(all.matches(&values("api down", &["l1"])));
        assert!(!all.matches(&values("api down", &["l2"])));
        // Without a condition of its own, any of them.
        let any = SummaryFilters::read(Some(&filters), None);
        assert!(any.matches(&values("api down", &["l2"])));
        assert!(!any.matches(&values("web down", &["l2"])));
        assert!(SummaryFilters::read(None, None).matches(&values("web", &[])));

        // Exercise all condition_type & condition_value branches + SummaryKind parse/as_str.
        for (raw, expected) in [
            ("Incident", Some(SummaryKind::Incident)),
            ("Alert", Some(SummaryKind::Alert)),
            ("Incident Episode", Some(SummaryKind::IncidentEpisode)),
            ("Alert Episode", Some(SummaryKind::AlertEpisode)),
            ("Unknown", None),
        ] {
            assert_eq!(SummaryKind::parse(raw), expected);
            if let Some(k) = expected {
                assert_eq!(k.as_str(), raw);
            }
        }
        let all_ops = json!([
            { "checkOn": "A", "conditionType": "Equal To", "value": "x" },
            { "checkOn": "A", "conditionType": "Not Equal To", "value": 1 },
            { "checkOn": "A", "conditionType": "Greater Than", "value": true },
            { "checkOn": "A", "conditionType": "Less Than", "value": [{ "_id": "id1" }, { "value": "v2" }] },
            { "checkOn": "A", "conditionType": "Greater Than Or Equal To", "value": null },
            { "checkOn": "A", "conditionType": "Less Than Or Equal To", "value": "1" },
            { "checkOn": "A", "conditionType": "Contains All", "value": ["a"] },
            { "checkOn": "A", "conditionType": "Not Contains", "value": "z" },
            { "checkOn": "A", "conditionType": "Starts With", "value": "a" },
            { "checkOn": "A", "conditionType": "Ends With", "value": "z" },
            { "checkOn": "A", "conditionType": "Is Empty" },
            { "checkOn": "A", "conditionType": "Is Not Empty" },
            { "checkOn": "A", "conditionType": "True" },
            { "checkOn": "A", "conditionType": "False" },
            { "checkOn": "A", "conditionType": "NotARealOp", "value": "x" }
        ]);
        let parsed = SummaryFilters::read(Some(&all_ops), Some("Any"));
        assert!(parsed.matches(&HashMap::from([(
            "A",
            ConditionValue::Text("x".to_string())
        )])));
    }

    #[tokio::test]
    async fn live_pg_build_summary_blocks_covers_all_four_kinds_filters_timelines_and_empty(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let label_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        let inc_created_st = Uuid::new_v4();
        let inc_ack_st = Uuid::new_v4();
        let inc_res_st = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        let alert_created_st = Uuid::new_v4();
        let alert_res_st = Uuid::new_v4();
        let alert_sev = Uuid::new_v4();

        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Project",
            json!({ "_id": project_id, "name": "SumProj", "slug": "sumproj" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "User",
            json!({ "_id": user_id, "email": "oncall@sum.test", "name": "On Call", "slug": "oncall-sum" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Team",
            json!({ "_id": team_id, "projectId": project_id, "name": "SRE", "slug": "sre" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Label",
            json!({ "_id": label_id, "projectId": project_id, "name": "Tier1", "slug": "tier1", "color": "#ff0000" }),
        )
        .await?;
        let mon_status_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "MonitorStatus",
            json!({ "_id": mon_status_id, "projectId": project_id, "name": "Up", "slug": "up", "color": "#22c55e", "priority": 1 }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Monitor",
            json!({ "_id": mon_id, "projectId": project_id, "name": "API Monitor", "slug": "api-mon", "monitorType": "Website", "currentMonitorStatusId": mon_status_id }),
        )
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mon_id)
            .bind(label_id)
            .execute(&pool)
            .await?;

        for (id, name, order, is_ack, is_res) in [
            (inc_created_st, "Created", 1, false, false),
            (inc_ack_st, "Acknowledged", 2, true, false),
            (inc_res_st, "Resolved", 3, false, true),
        ] {
            crate::test_helpers::seed_row(
                &pool,
                &project_id.to_string(),
                "IncidentState",
                json!({
                    "_id": id,
                    "projectId": project_id,
                    "name": name,
                    "slug": name.to_lowercase(),
                    "color": "#ef4444",
                    "order": order,
                    "isAcknowledgedState": is_ack,
                    "isResolvedState": is_res,
                }),
            )
            .await?;
        }
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "IncidentSeverity",
            json!({ "_id": inc_sev, "projectId": project_id, "name": "Critical", "slug": "critical", "color": "#ef4444", "order": 1 }),
        )
        .await?;
        for (id, name, order, is_res) in [
            (alert_created_st, "Triggered", 1, false),
            (alert_res_st, "Resolved", 2, true),
        ] {
            crate::test_helpers::seed_row(
                &pool,
                &project_id.to_string(),
                "AlertState",
                json!({
                    "_id": id,
                    "projectId": project_id,
                    "name": name,
                    "color": "#ef4444",
                    "order": order,
                    "isResolvedState": is_res,
                }),
            )
            .await?;
        }
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "AlertSeverity",
            json!({ "_id": alert_sev, "projectId": project_id, "name": "High", "slug": "high", "color": "#f97316", "order": 1 }),
        )
        .await?;

        let now = Utc::now();
        let from = now - chrono::Duration::days(7);
        let all_items = vec![items::ALL.to_string()];

        // 1. Empty periods across all 4 kinds.
        for kind in [
            SummaryKind::Incident,
            SummaryKind::Alert,
            SummaryKind::IncidentEpisode,
            SummaryKind::AlertEpisode,
        ] {
            let blocks = build_summary_blocks(
                &pool,
                &SummaryContent {
                    kind,
                    project_id,
                    items: &all_items,
                    filters: &SummaryFilters::default(),
                    from,
                    zone: Tz::UTC,
                    dashboard_url: "https://oneuptime.test/dashboard",
                },
                1,
                now,
                "",
            )
            .await?;
            assert!(blocks.len() >= 4);
        }

        // 2. Seed Incident (with monitor, label, owner user+team, ack & resolve timelines), Alert, IncidentEpisode, AlertEpisode!
        let inc_id = Uuid::new_v4();
        let alert_id = Uuid::new_v4();
        let inc_ep_id = Uuid::new_v4();
        let alert_ep_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Incident",
            json!({
                "_id": inc_id,
                "projectId": project_id,
                "title": "API Outage",
                "description": "500s everywhere",
                "incidentNumber": 42,
                "incidentNumberWithPrefix": "INC-42",
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_res_st,
                "declaredAt": (now - chrono::Duration::hours(2)).to_rfc3339(),
            }),
        )
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(mon_id)
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(label_id)
            .execute(&pool)
            .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "IncidentOwnerUser",
            json!({ "_id": Uuid::new_v4(), "projectId": project_id, "incidentId": inc_id, "userId": user_id }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "IncidentOwnerTeam",
            json!({ "_id": Uuid::new_v4(), "projectId": project_id, "incidentId": inc_id, "teamId": team_id }),
        )
        .await?;
        for (st, ago_mins) in [(inc_ack_st, 90_i64), (inc_res_st, 30_i64)] {
            let tid = Uuid::new_v4();
            crate::test_helpers::seed_row(
                &pool,
                &project_id.to_string(),
                "IncidentStateTimeline",
                json!({
                    "_id": tid,
                    "projectId": project_id,
                    "incidentId": inc_id,
                    "incidentStateId": st,
                    "createdByUserId": user_id,
                }),
            )
            .await?;
            sqlx::query(
                r#"UPDATE "IncidentStateTimeline" SET "createdAt" = NOW() - make_interval(mins => $2::int) WHERE "_id" = $1"#,
            )
            .bind(tid)
            .bind(ago_mins as i32)
            .execute(&pool)
            .await?;
        }

        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Alert",
            json!({
                "_id": alert_id,
                "projectId": project_id,
                "title": "High CPU",
                "alertNumber": 7,
                "alertSeverityId": alert_sev,
                "currentAlertStateId": alert_created_st,
                "monitorId": mon_id,
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "IncidentEpisode",
            json!({
                "_id": inc_ep_id,
                "projectId": project_id,
                "title": "Checkout Episode",
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_res_st,
                "resolvedAt": now.to_rfc3339(),
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "AlertEpisode",
            json!({
                "_id": alert_ep_id,
                "projectId": project_id,
                "title": "",
                "alertSeverityId": alert_sev,
                "currentAlertStateId": alert_created_st,
            }),
        )
        .await?;

        // Filtered Incident summary exercising labels, owners, monitors, and monitor labels!
        let inc_filters = SummaryFilters::read(
            Some(&json!([
                { "checkOn": "Incident Labels", "conditionType": "Contains Any", "value": [label_id.to_string()] },
                { "checkOn": "Incident Owner", "conditionType": "Contains Any", "value": [user_id.to_string()] },
                { "checkOn": "Monitors", "conditionType": "Contains Any", "value": [mon_id.to_string()] },
                { "checkOn": "Monitor Labels", "conditionType": "Contains Any", "value": [label_id.to_string()] },
            ])),
            Some("All"),
        );
        let inc_blocks = build_summary_blocks(
            &pool,
            &SummaryContent {
                kind: SummaryKind::Incident,
                project_id,
                items: &all_items,
                filters: &inc_filters,
                from,
                zone: Tz::UTC,
                dashboard_url: "https://oneuptime.test/dashboard/",
            },
            7,
            now,
            "Weekly Ops",
        )
        .await?;
        assert!(inc_blocks.len() >= 8);

        for kind in [
            SummaryKind::Alert,
            SummaryKind::IncidentEpisode,
            SummaryKind::AlertEpisode,
        ] {
            let blocks = build_summary_blocks(
                &pool,
                &SummaryContent {
                    kind,
                    project_id,
                    items: &all_items,
                    filters: &SummaryFilters::default(),
                    from,
                    zone: Tz::UTC,
                    dashboard_url: "https://oneuptime.test/dashboard",
                },
                7,
                now,
                "Digest",
            )
            .await?;
            assert!(blocks.len() >= 6);
        }

        // Exercise `not_listed() > 0` ("And N more ... View all ...") across all 4 SummaryKind variants!
        let overflow_tally = Tally {
            total: 5,
            ..Tally::default()
        };
        let rules = StateRules::default();
        for kind in [
            SummaryKind::Incident,
            SummaryKind::Alert,
            SummaryKind::IncidentEpisode,
            SummaryKind::AlertEpisode,
        ] {
            let mut blocks = Vec::new();
            let content = SummaryContent {
                kind,
                project_id,
                items: &all_items,
                filters: &SummaryFilters::default(),
                from,
                zone: Tz::UTC,
                dashboard_url: "https://oneuptime.test/dashboard",
            };
            let is_ep = matches!(
                kind,
                SummaryKind::IncidentEpisode | SummaryKind::AlertEpisode
            );
            let tables = tables_of(kind);
            append_kind_list_blocks(
                &content,
                &tables,
                &rules,
                &overflow_tally,
                is_ep,
                &mut blocks,
            );
            assert_eq!(blocks.len(), 2);
        }
        Ok(())
    }

    /// A summary counts a private record as any other. Whoever reads the channel may not be
    /// allowed to read it, so the list has its number and its link, and none of its fields: not
    /// its title, its state, who took it or what it affects. Once it is no longer private it is
    /// listed in full.
    #[tokio::test]
    async fn a_private_record_is_listed_by_its_number_alone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let ids: Vec<Uuid> = (0..9).map(|_| Uuid::new_v4()).collect();
        let [project_id, user_id, up, monitor, own_monitor, ..] = ids[..] else {
            return Err("too few ids".into());
        };
        let project = project_id.to_string();
        let states = [("IncidentState", ids[5]), ("AlertState", ids[6])];
        let severities = [("IncidentSeverity", ids[7]), ("AlertSeverity", ids[8])];
        let seed = |table: &'static str, row: Value| {
            let (pool, project) = (&pool, &project);
            async move { crate::test_helpers::seed_row(pool, project, table, row).await }
        };
        seed("Project", json!({ "_id": project_id, "name": "Shop" })).await?;
        seed(
            "User",
            json!({ "_id": user_id, "email": "ada@example.com", "name": "Ada Lovelace" }),
        )
        .await?;
        seed(
            "MonitorStatus",
            json!({ "_id": up, "name": "Up", "color": "#22c55e", "priority": 1 }),
        )
        .await?;
        for (id, name) in [(monitor, "Shop front"), (own_monitor, "Payroll")] {
            seed(
                "Monitor",
                json!({ "_id": id, "name": name, "monitorType": "Manual", "currentMonitorStatusId": up }),
            )
            .await?;
        }
        for (table, id) in states {
            seed(
                table,
                json!({ "_id": id, "name": "Taken", "color": "#ef4444", "order": 1, "isAcknowledgedState": true }),
            )
            .await?;
        }
        for (table, id) in severities {
            seed(
                table,
                json!({ "_id": id, "name": "Critical", "color": "#ef4444", "order": 1 }),
            )
            .await?;
        }

        let now = Utc::now();
        let [(_, incident_state), (_, alert_state)] = states;
        let [(_, incident_severity), (_, alert_severity)] = severities;
        for (kind, noun, number_column, prefix) in [
            (SummaryKind::Incident, "incident", "incidentNumber", "INC-"),
            (SummaryKind::Alert, "alert", "alertNumber", "#"),
            (
                SummaryKind::IncidentEpisode,
                "episode",
                "episodeNumber",
                "IE-",
            ),
            (SummaryKind::AlertEpisode, "episode", "episodeNumber", "AE-"),
        ] {
            let tables = tables_of(kind);
            let of_incidents = tables.severity_table == "IncidentSeverity";
            let (state, severity) = if of_incidents {
                (incident_state, incident_severity)
            } else {
                (alert_state, alert_severity)
            };
            let (private, public) = (Uuid::new_v4(), Uuid::new_v4());
            for (id, number, title, is_private, on) in [
                (private, 7, "Salaries were sent twice", true, own_monitor),
                (public, 8, "Checkout is down", false, monitor),
            ] {
                let mut row = json!({
                    "_id": id,
                    "title": title,
                    "description": "Tell nobody",
                    "isPrivate": is_private,
                });
                row[number_column] = json!(number);
                if prefix != "#" {
                    row[format!("{number_column}WithPrefix")] = json!(format!("{prefix}{number}"));
                }
                row[tables.state_column] = json!(state);
                row[tables.severity_column] = json!(severity);
                if kind == SummaryKind::Alert {
                    row["monitorId"] = json!(on);
                }
                seed(tables.table, row).await?;
                if kind == SummaryKind::Incident {
                    sqlx::query(
                        r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#,
                    )
                    .bind(id)
                    .bind(on)
                    .execute(&pool)
                    .await?;
                }
                if let Some((timeline, state_column)) = tables.timeline_table {
                    let mut entry =
                        json!({ "createdByUserId": user_id, "startsAt": now.to_rfc3339() });
                    entry[tables.record_column] = json!(id);
                    entry[state_column] = json!(state);
                    seed(timeline, entry).await?;
                }
            }

            let items = vec![items::ALL.to_string()];
            let content = SummaryContent {
                kind,
                project_id,
                items: &items,
                filters: &SummaryFilters::default(),
                from: now - chrono::Duration::days(7),
                zone: Tz::UTC,
                dashboard_url: "https://oneuptime.example.com/dashboard",
            };
            let said = || async {
                let blocks = build_summary_blocks(&pool, &content, 7, now, "Weekly").await?;
                let texts = blocks.iter().filter_map(|block| match block {
                    PostBlock::Markdown(text) => Some(text.as_str()),
                    _ => None,
                });
                Ok::<_, sqlx::Error>(texts.collect::<Vec<_>>().join("\n"))
            };
            let while_private = said().await?;
            let link = format!(
                "**[{prefix}7](https://oneuptime.example.com/dashboard/{project_id}/{}/{private})** (private {noun})",
                tables.path
            );
            assert!(
                while_private.lines().any(|line| line == link),
                "{kind:?}: {link}\n{while_private}"
            );
            for hidden in ["Salaries", "Tell nobody", "Payroll"] {
                assert!(
                    !while_private.contains(hidden),
                    "{kind:?} tells of {hidden}:\n{while_private}"
                );
            }
            assert!(
                while_private.contains("Checkout is down"),
                "{while_private}"
            );
            assert_eq!(
                while_private.matches("Severity: ").count(),
                1,
                "only the public one says its own:\n{while_private}"
            );
            for counted in ["**Total:** 2 ", "Critical: **2**", "Taken: **2**"] {
                assert!(
                    while_private.contains(counted),
                    "{counted}\n{while_private}"
                );
            }

            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{}" SET "isPrivate" = FALSE WHERE "_id" = $1"#,
                tables.table
            )))
            .bind(private)
            .execute(&pool)
            .await?;
            let while_public = said().await?;
            assert!(
                while_public.contains("Salaries were sent twice"),
                "{while_public}"
            );
            assert!(!while_public.contains("(private"), "{while_public}");
        }
        Ok(())
    }
}
