//! The groups of issues one mistake made, as a reader sees them (Node's
//! `Server/Utils/DataSecurity/DataSecurityIssueGroups.ts`, #10370 and #10739, at
//! `9d77202ce4e`): what the Issues list's Group by cause draws.
//!
//! A group's name and facts come from many stores' tags and names - the module, the stack, the
//! identity, the pattern - so each reader is answered the group of the stores they may read:
//!
//! - a reader of Data Security issues across the whole project gets every group whole, as it is
//!   kept;
//! - a reader whose read is held to some labels (or to the issues they own, or a block with labels
//!   takes some away) gets each group as the issues they may read make it - read through the same
//!   rule the Issues list's rows are. A group they may read whole is the group as it is kept. One
//!   cut down to the stores they may read says only what those stores are: its counts are theirs,
//!   its facts are worked out again from their stores alone ([`facts_of_stores`]), it has no
//!   OneUptime AI name, and it shows its pull request only when that pull request fixes one of
//!   their issues;
//! - a group of which they may read fewer than two issues is none of theirs;
//! - the code that declares the stores is its repository's: who may not read that repository gets
//!   the group without it, and without the name OneUptime AI gave it, which may rest on it.
//!
//! Nothing says a group was cut down: that alone would tell of the stores left out.

use super::grouping::{facts_of_stores, Cause, GroupFacts, GroupStore, Tags};
use crate::caller_guard::{holds_any_of, Model};
use chrono::{DateTime, Duration, Utc};
use ou_code_host::declared_code::managed_as_code;
use ou_database_agent::js::{is_js_uuid, locale_compare};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How long a group whose issues are all fixed stays in the list
/// (`FIXED_GROUP_SHOWN_FOR_IN_DAYS`).
pub const FIXED_GROUP_SHOWN_FOR_IN_DAYS: i64 = 7;
/// The most groups one read answers (`MAX_GROUPS_LISTED`).
pub const MAX_GROUPS_LISTED: usize = 200;
/// The most of the listed groups' issues read to count them (`MAX_ISSUES_COUNTED`).
const MAX_ISSUES_COUNTED: u32 = 20_000;
/// The most stores read at once (`STORE_PAGE_SIZE`).
const STORE_PAGE_SIZE: usize = 500;
/// `MIN_ISSUES_PER_GROUP`: a group of one would say there are others.
const MIN_ISSUES_PER_GROUP: usize = 2;

/// How much of a project's groups a reader reads (`IssueGroupReadScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadScope {
    /// Every group whole: a reader of Data Security issues across the whole project.
    Whole,
    /// Each group as the issues they may read make it.
    Held,
    /// None: they read no Data Security issue.
    None,
}

/// `getReadScope`.
pub fn read_scope(props: &InteractionProps) -> ReadScope {
    let readers = Model::Table("DataSecurityIssue").permissions(DatabaseRequestType::Read);
    if props.is_root || props.is_master_admin || holds_any_of(props, readers, None, true) {
        return ReadScope::Whole;
    }
    if holds_any_of(props, readers, None, false) {
        ReadScope::Held
    } else {
        ReadScope::None
    }
}

/// Those of the code repositories `ids` that the reader may read.
pub(super) async fn readable_repositories(
    service: &PgService,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, DbError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let table = find_table("CodeRepository")
        .ok_or_else(|| DbError::Database("CodeRepository is not in the schema.".to_string()))?;
    match service.ids_read_among(table, ids, props).await {
        Ok(read) => Ok(read.into_iter().collect()),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(HashSet::new()),
        Err(error) => Err(error),
    }
}

/// `canReadAny`: whether the reader reads any group, whole or held to what they may read.
pub fn can_read_any(props: &InteractionProps) -> bool {
    read_scope(props) != ReadScope::None
}

/// How many issues a group holds, how many are open, and how many are fixed (`GroupCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    all: usize,
    open: usize,
    fixed: usize,
}

/// `countOf`: an open issue's status is `Open`; a fixed one's `Resolved` - its check passed, or a
/// person marked it resolved.
fn count_of<'a>(statuses: impl Iterator<Item = &'a str>) -> Counts {
    let mut counts = Counts::default();
    for status in statuses {
        counts.all += 1;
        match status {
            "Open" => counts.open += 1,
            "Resolved" => counts.fixed += 1,
            _ => {}
        }
    }
    counts
}

/// One of a group's issues a reader may read (`ReadableGroupMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The issue.
    pub issue_id: String,
    /// Its store.
    pub data_store_id: String,
    /// Its status.
    pub status: String,
}

/// A group as it is kept.
#[derive(Debug, Clone)]
struct KeptGroup {
    id: String,
    group_key: String,
    check_id: String,
    cause: String,
    facts: Option<Value>,
    name: Option<String>,
    code_task_id: Option<Uuid>,
}

/// Where a group's pull request stands, for one reader (`DataSecurityIssueGroupFix
/// .readFixState`): Code's to say.
#[async_trait::async_trait]
pub trait GroupFixState: Send + Sync + std::fmt::Debug {
    /// The state of the Code task `task_id` asked for a group's fix, as `props` may read it, or
    /// `None` when it cannot be read.
    async fn read(
        &self,
        project_id: Uuid,
        task_id: Uuid,
        props: &InteractionProps,
    ) -> Option<Value>;
}

/// A group's row: its id, key, check, cause, facts, AI name and Code task.
type GroupRow = (
    Uuid,
    String,
    String,
    String,
    Option<Value>,
    Option<String>,
    Option<Uuid>,
);

/// A store's row, as grouping reads it: its id, name, kind, provider, region, account and tags.
type StoreRow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
);

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The project's groups the list reads: those with open issues, and those fixed in the last
/// [`FIXED_GROUP_SHOWN_FOR_IN_DAYS`] days - or `asked`, whatever they hold. Newest first, as
/// Node's reads order them when asked for no order.
async fn read_groups(
    pool: &PgPool,
    project_id: Uuid,
    asked: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<KeptGroup>, DbError> {
    const COLUMNS: &str = r#""_id", "groupKey", "checkId", "cause", "facts", "name", "codeTaskId""#;
    let rows: Vec<GroupRow> = if asked.is_empty() {
        let mut open: Vec<_> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COLUMNS} FROM "DataSecurityIssueGroup"
                   WHERE "projectId" = $1 AND "openIssueCount" > 0 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT $2"#
        )))
        .bind(project_id)
        .bind(MAX_GROUPS_LISTED as i64)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        let fixed: Vec<_> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COLUMNS} FROM "DataSecurityIssueGroup"
                   WHERE "projectId" = $1 AND "openIssueCount" = 0 AND "fixedAt" >= $2
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT $3"#
        )))
        .bind(project_id)
        .bind(now - Duration::days(FIXED_GROUP_SHOWN_FOR_IN_DAYS))
        .bind(MAX_GROUPS_LISTED as i64)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        open.extend(fixed);
        open
    } else {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COLUMNS} FROM "DataSecurityIssueGroup"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT $3"#
        )))
        .bind(project_id)
        .bind(asked)
        .bind(asked.len() as i64)
        .fetch_all(pool)
        .await
        .map_err(db)?
    };
    Ok(rows
        .into_iter()
        .map(
            |(id, group_key, check_id, cause, facts, name, code_task_id)| KeptGroup {
                id: id.to_string(),
                group_key,
                check_id,
                cause,
                facts,
                name,
                code_task_id,
            },
        )
        .collect())
}

/// `count`: how many issues each group holds, how many are open and how many are fixed - read
/// now.
async fn count(
    pool: &PgPool,
    project_id: Uuid,
    group_ids: &[Uuid],
) -> Result<HashMap<String, Counts>, DbError> {
    let rows: Vec<(Option<Uuid>, Option<String>)> = sqlx::query_as(
        r#"SELECT "dataSecurityIssueGroupId", "status" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(group_ids)
    .bind(i64::from(MAX_ISSUES_COUNTED))
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut statuses: HashMap<String, Vec<String>> = HashMap::new();
    for (group, status) in rows {
        statuses
            .entry(group.map(|id| id.to_string()).unwrap_or_default())
            .or_default()
            .push(status.unwrap_or_default());
    }
    Ok(statuses
        .into_iter()
        .map(|(group, list)| (group, count_of(list.iter().map(String::as_str))))
        .collect())
}

/// `readReadableMembers`: of these groups, the issues the reader may read, by group - read through
/// the reader's own permissions, as the Issues list reads its rows. None, for a reader who may
/// read none.
pub async fn readable_members(
    service: &PgService,
    project_id: Uuid,
    group_ids: &[String],
    props: &InteractionProps,
) -> Result<HashMap<String, Vec<Member>>, DbError> {
    let mut members: HashMap<String, Vec<Member>> = HashMap::new();
    if group_ids.is_empty() {
        return Ok(members);
    }
    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue is not in the schema.".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "dataSecurityIssueGroupId".to_string(),
        json!({ "_type": "Includes", "value": group_ids }),
    );
    let mut select = Map::new();
    for column in ["_id", "status", "dataStoreId", "dataSecurityIssueGroupId"] {
        select.insert(column.to_string(), json!(true));
    }
    let found = match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            MAX_ISSUES_COUNTED,
            props,
            false,
        )
        .await
    {
        Ok(found) => found,
        Err(DbError::NotAuthorized(_)) => return Ok(members),
        Err(error) => return Err(error),
    };
    let text = |row: &Map<String, Value>, column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase()
    };
    for row in &found.rows {
        let (group, issue) = (text(row, "dataSecurityIssueGroupId"), text(row, "_id"));
        if group.is_empty() || issue.is_empty() {
            continue;
        }
        members.entry(group).or_default().push(Member {
            issue_id: issue,
            data_store_id: text(row, "dataStoreId"),
            status: row
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        });
    }
    Ok(members)
}

/// The stores of `ids`, as grouping reads them, in their names' order (`getFactsOfMembers`).
pub(crate) async fn stores_of(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<GroupStore>, DbError> {
    let mut stores = Vec::new();
    for batch in ids.chunks(STORE_PAGE_SIZE) {
        let rows: Vec<StoreRow> = sqlx::query_as(
            r#"SELECT "_id", "name", "kind", "provider", "region", "cloudAccountNumber", "cloudTags"
                   FROM "DataStore"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(batch)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        for (id, name, kind, provider, region, account, tags) in rows {
            let tags = read_cloud_tags(tags.as_ref());
            let some = |text: Option<String>| text.filter(|text| !text.is_empty());
            stores.push(GroupStore {
                id: id.to_string(),
                name: name.unwrap_or_default(),
                kind: some(kind),
                provider: some(provider),
                region: some(region),
                account_number: some(account),
                managed_as_code: managed_as_code(&tags),
                tags,
                creator: None,
            });
        }
    }
    stores.sort_by(|a, b| {
        locale_compare(&a.name, &b.name).then_with(|| locale_compare(&a.id, &b.id))
    });
    Ok(stores)
}

/// `readCloudTags`, as grouping reads them: each tag a string.
pub(crate) fn read_cloud_tags(value: Option<&Value>) -> Tags {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
        .collect()
}

/// `readFixText`: a text held to `max` UTF-16 code units; `""` for anything else.
fn fix_text(value: Option<&Value>, max: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| ou_database_agent::js::utf16_prefix(text, max).to_string())
        .unwrap_or_default()
}

/// The issues an infrastructure fix's context lists (`getInfrastructureFixTaskContext`): its
/// stores' issues, when it is one - a group, a request and a store.
fn infrastructure_fix_issue_ids(value: Option<&Value>) -> Vec<String> {
    let Some(fix) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let ids: Vec<String> = fix
        .get("stores")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(200)
        .filter_map(Value::as_object)
        .filter(|store| !fix_text(store.get("name"), 300).is_empty())
        .map(|store| fix_text(store.get("issueId"), 100))
        .filter(|id| !id.is_empty())
        .collect();
    let has_request =
        !ou_database_agent::js::js_trim(&fix_text(fix.get("request"), 20_000)).is_empty();
    if fix_text(fix.get("groupId"), 100).is_empty() || !has_request || ids.is_empty() {
        return Vec::new();
    }
    ids
}

/// `TelemetryLeakSignal`'s values.
const TELEMETRY_LEAK_SIGNALS: [&str; 8] = [
    "Logs",
    "Spans",
    "Exceptions",
    "AiCalls",
    "Metrics",
    "RumLogs",
    "RumSpans",
    "RumSessions",
];

/// The issues a telemetry fix's context fixes, each once (`getTelemetryLeakFixTaskContext` and
/// `getTelemetryLeakFixIssueIds`): its leaks' issues, then its listed issues', when it is one - a
/// service, a request and a leak.
pub(super) fn telemetry_leak_fix_issue_ids(value: Option<&Value>) -> Vec<String> {
    let Some(fix) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let signal_of = |item: &Map<String, Value>| {
        item.get("signal")
            .and_then(Value::as_str)
            .is_some_and(|signal| TELEMETRY_LEAK_SIGNALS.contains(&signal))
    };
    let leaks: Vec<String> = fix
        .get("leaks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|leak| {
            !fix_text(leak.get("dataTypeId"), 200).is_empty()
                && !fix_text(leak.get("location"), 300).is_empty()
                && signal_of(leak)
                && matches!(
                    leak.get("handling").and_then(Value::as_str),
                    Some("CallSite" | "RedactionStep")
                )
        })
        .map(|leak| fix_text(leak.get("issueId"), 100))
        .filter(|id| !id.is_empty())
        .take(50)
        .collect();
    let has_request =
        !ou_database_agent::js::js_trim(&fix_text(fix.get("request"), 20_000)).is_empty();
    if fix_text(fix.get("serviceId"), 100).is_empty() || !has_request || leaks.is_empty() {
        return Vec::new();
    }
    let issues: Vec<String> = fix
        .get("issues")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|issue| signal_of(issue))
        .map(|issue| fix_text(issue.get("issueId"), 100))
        .filter(|id| !id.is_empty())
        .take(20)
        .collect();
    let mut ids: Vec<String> = Vec::new();
    for id in leaks.into_iter().chain(issues) {
        let lower = id.to_lowercase();
        if !lower.is_empty() && !ids.contains(&lower) {
            ids.push(lower);
        }
    }
    ids
}

/// `DataSecurityFixTarget.readTask` and `issueIdsOfTask`: the Data Security issues the Code task
/// `task_id` - itself, or the first turn of the task it replies in - is for: the issue that asked
/// for it, and those an infrastructure or a telemetry fix lists.
pub(crate) async fn issue_ids_of_task(
    pool: &PgPool,
    task_id: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    type TaskRow = (
        Uuid,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<Uuid>,
        Option<Value>,
    );
    const SELECT: &str = r#"SELECT "_id", "projectId", "codeTaskId", "codeFixTaskType",
                                    "triggeredByDataSecurityIssueId", "taskContext"
                             FROM "AIRun""#;
    let run: Option<TaskRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"{SELECT} WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    let Some(run) = run else {
        return Ok(Vec::new());
    };
    let Some(project_id) = run.1 else {
        return Ok(Vec::new());
    };
    let task = match run.2 {
        Some(first) if first != run.0 => {
            let first: Option<TaskRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"{SELECT} WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
            )))
            .bind(first)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
            let Some(first) = first else {
                return Ok(Vec::new());
            };
            first
        }
        _ => run,
    };
    let (_, _, _, task_type, triggered_by, context) = task;
    let mut ids: Vec<String> = Vec::new();
    if let Some(issue) = triggered_by {
        ids.push(issue.to_string());
    }
    let context = context.as_ref();
    match task_type.as_deref() {
        Some("FixInfrastructureCode") => ids.extend(infrastructure_fix_issue_ids(
            context.and_then(|context| context.get("infrastructureFix")),
        )),
        Some("FixSensitiveDataInTelemetry") => ids.extend(telemetry_leak_fix_issue_ids(
            context.and_then(|context| context.get("telemetryLeakFix")),
        )),
        _ => {}
    }
    let mut seen = HashSet::new();
    Ok(ids
        .into_iter()
        .filter(|id| is_js_uuid(id) && seen.insert(id.clone()))
        .take(MAX_FIX_TARGET_ISSUES)
        .collect())
}

/// `isFixOfAnyOf`: whether the group's pull request fixes one of these issues - its task lists
/// the issues it fixes. A reader held to labels sees the pull request of a group cut down for them
/// only then. A task that cannot be read fixes none.
pub(crate) async fn is_fix_of_any_of(pool: &PgPool, task_id: Uuid, issue_ids: &[String]) -> bool {
    match issue_ids_of_task(pool, task_id).await {
        Ok(fixed) => {
            let fixed: HashSet<String> = fixed.into_iter().map(|id| id.to_lowercase()).collect();
            issue_ids
                .iter()
                .any(|issue| fixed.contains(&issue.to_lowercase()))
        }
        Err(error) => {
            tracing::debug!("DataSecurity groups: could not read task {task_id}: {error}");
            false
        }
    }
}

/// `MAX_FIX_TARGET_ISSUES`.
const MAX_FIX_TARGET_ISSUES: usize = 500;

/// Whether the project's OneUptime AI is on (`AIService.isProjectAIEnabled`): its project is
/// there, and `enableAi` is not off.
async fn is_project_ai_enabled(pool: &PgPool, project_id: Uuid) -> bool {
    let enabled: Result<Option<Option<bool>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    matches!(enabled, Ok(Some(enabled)) if enabled != Some(false))
}

/// What the list reads with.
#[derive(Debug, Clone, Copy)]
pub struct IssueGroups<'a> {
    /// The records' service, for the reader's own reads.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// Where a group's pull request stands, as Code says it.
    pub fix_state: &'a dyn GroupFixState,
}

/// A group, as one reader may read it (`DataSecurityIssueGroupJSON`).
#[derive(Debug, Clone, PartialEq)]
struct ListedGroup {
    json: Value,
    open: usize,
    all: usize,
    group_id: String,
}

impl IssueGroups<'_> {
    /// `DataSecurityIssueGroups.list`: the project's groups with open issues, and those fixed in
    /// the last [`FIXED_GROUP_SHOWN_FOR_IN_DAYS`] days - or, with `group_ids`, those groups
    /// whatever they hold. The most open issues first. Each as the reader may read it
    /// (`DataSecurityIssueGroupsJSON`).
    pub async fn list(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        group_ids: Option<&Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, DbError> {
        let scope = read_scope(props);
        let nothing = json!({ "groups": [], "largestGroupSize": 0 });
        if scope == ReadScope::None {
            return Ok(nothing);
        }
        let asked: Vec<Uuid> = group_ids
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| is_js_uuid(id))
            .take(MAX_GROUPS_LISTED)
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let groups = read_groups(self.pool, project_id, &asked, now).await?;
        if groups.is_empty() {
            return Ok(nothing);
        }
        let ids: Vec<Uuid> = groups
            .iter()
            .filter_map(|group| Uuid::parse_str(&group.id).ok())
            .collect();
        let counts = count(self.pool, project_id, &ids).await?;
        // A reader held to labels: the issues of each group they may read.
        let readable = if scope == ReadScope::Held {
            let names: Vec<String> = groups.iter().map(|group| group.id.clone()).collect();
            Some(readable_members(self.service, project_id, &names, props).await?)
        } else {
            None
        };
        let is_ai_on = is_project_ai_enabled(self.pool, project_id).await;
        let of_facts: Vec<(&KeptGroup, GroupFacts)> = groups
            .iter()
            .filter_map(|group| Some((group, GroupFacts::read(group.facts.as_ref())?)))
            .collect();
        let repositories: Vec<Uuid> = of_facts
            .iter()
            .filter_map(|(_, facts)| facts.code.as_ref()?.repository())
            .collect();
        let repositories = readable_repositories(self.service, &repositories, props).await?;
        let mut listed: Vec<ListedGroup> = Vec::new();
        for (group, mut facts) in of_facts {
            let is_code_told = facts.code.as_ref().is_none_or(|code| {
                code.repository()
                    .is_some_and(|repository| repositories.contains(&repository))
            });
            if !is_code_told {
                facts.code = None;
            }
            let count = counts.get(&group.id).copied().unwrap_or_default();
            if count.all == 0 {
                continue;
            }
            let members = readable
                .as_ref()
                .map(|readable| readable.get(&group.id).cloned().unwrap_or_default());
            // A group of fewer than two of their issues is none of theirs.
            if members
                .as_ref()
                .is_some_and(|members| members.len() < MIN_ISSUES_PER_GROUP)
            {
                continue;
            }
            if let Some(members) = members.filter(|members| members.len() < count.all) {
                listed.push(
                    self.cut_down(project_id, group, &facts, &members, props)
                        .await?,
                );
                continue;
            }
            let fix = match group.code_task_id {
                Some(task_id) => self.fix_state.read(project_id, task_id, props).await,
                None => None,
            };
            let cause = if Cause::read(&group.cause).is_some() {
                group.cause.clone()
            } else {
                facts.cause.as_str().to_string()
            };
            let mut json = json!({
                "groupId": group.id,
                "checkId": if group.check_id.is_empty() { facts.check_id.clone() } else { group.check_id.clone() },
                "cause": cause,
                "facts": Value::Object(facts.to_json()),
                "issueCount": count.all,
                "openIssueCount": count.open,
                "fixedIssueCount": count.fixed,
            });
            if let (true, Some(name)) = (
                is_ai_on && is_code_told,
                group.name.as_ref().filter(|name| !name.is_empty()),
            ) {
                json["name"] = json!(name);
            }
            if let Some(fix) = fix {
                json["fix"] = fix;
            }
            listed.push(ListedGroup {
                json,
                open: count.open,
                all: count.all,
                group_id: group.id.clone(),
            });
        }
        listed.sort_by(|left, right| {
            right
                .open
                .cmp(&left.open)
                .then_with(|| right.all.cmp(&left.all))
                .then_with(|| locale_compare(&left.group_id, &right.group_id))
        });
        let largest = listed
            .iter()
            .filter(|group| group.open > 0)
            .map(|group| group.all)
            .max()
            .unwrap_or(0);
        Ok(json!({
            "groups": listed.into_iter().map(|group| group.json).collect::<Vec<_>>(),
            "largestGroupSize": largest,
        }))
    }

    /// `DataSecurityIssueGroups.forIssue`: the group an issue is one of, for the reader.
    /// `None` for an issue the reader may not read, one in no group, a reader who reads no groups,
    /// or a group of which they may read fewer than two issues.
    pub async fn for_issue(
        &self,
        project_id: Uuid,
        issue_id: Uuid,
        props: &InteractionProps,
        now: DateTime<Utc>,
    ) -> Result<Option<Value>, DbError> {
        if !can_read_any(props) {
            return Ok(None);
        }
        let table = find_table("DataSecurityIssue").ok_or_else(|| {
            DbError::Database("DataSecurityIssue is not in the schema.".to_string())
        })?;
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(issue_id.to_string()));
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        select.insert("dataSecurityIssueGroupId".to_string(), json!(true));
        let found = match self
            .service
            .find_by(table, query, Some(&select), None, 0, 1, props, false)
            .await
        {
            Ok(found) => found,
            Err(DbError::NotAuthorized(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(group_id) = found
            .rows
            .first()
            .and_then(|row| row.get("dataSecurityIssueGroupId"))
            .and_then(ou_db_pg::relation_id::read)
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let listed = self
            .list(project_id, props, Some(&json!([group_id])), now)
            .await?;
        Ok(listed
            .get("groups")
            .and_then(Value::as_array)
            .and_then(|groups| groups.first())
            .cloned())
    }

    /// `toCutDownGroup`: a group cut down to the issues a reader held to labels may read - their
    /// counts, the facts their stores alone make, no name, and its pull request only when it
    /// fixes one of their issues.
    async fn cut_down(
        &self,
        project_id: Uuid,
        group: &KeptGroup,
        facts: &GroupFacts,
        members: &[Member],
        props: &InteractionProps,
    ) -> Result<ListedGroup, DbError> {
        let mut store_ids: Vec<Uuid> = Vec::new();
        for member in members {
            if let Ok(id) = Uuid::parse_str(&member.data_store_id) {
                if !store_ids.contains(&id) {
                    store_ids.push(id);
                }
            }
        }
        let stores = stores_of(self.pool, project_id, &store_ids).await?;
        let refs: Vec<&GroupStore> = stores.iter().collect();
        let facts = facts_of_stores(facts, Some(&group.group_key), &refs);
        let count = count_of(members.iter().map(|member| member.status.as_str()));
        let issue_ids: Vec<String> = members
            .iter()
            .map(|member| member.issue_id.clone())
            .collect();
        let fix = match group.code_task_id {
            Some(task_id) if is_fix_of_any_of(self.pool, task_id, &issue_ids).await => {
                self.fix_state.read(project_id, task_id, props).await
            }
            _ => None,
        };
        let mut json = json!({
            "groupId": group.id,
            "checkId": if group.check_id.is_empty() { facts.check_id.clone() } else { group.check_id.clone() },
            "cause": facts.cause.as_str(),
            "facts": Value::Object(facts.to_json()),
            "issueCount": count.all,
            "openIssueCount": count.open,
            "fixedIssueCount": count.fixed,
        });
        if let Some(fix) = fix {
            json["fix"] = fix;
        }
        Ok(ListedGroup {
            json,
            open: count.open,
            all: count.all,
            group_id: group.id.clone(),
        })
    }
}

/// Where a group's pull request stands, as Code says it to the reader
/// (`ou_ai::code_task::group_fix`).
#[derive(Debug, Clone, Copy)]
pub struct CodeFixState<'a> {
    /// The records' service, for the reader's read of the repository.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
}

#[async_trait::async_trait]
impl GroupFixState for CodeFixState<'_> {
    async fn read(
        &self,
        project_id: Uuid,
        task_id: Uuid,
        props: &InteractionProps,
    ) -> Option<Value> {
        ou_ai::code_task::group_fix::group_fix_state(
            self.service,
            self.pool,
            project_id,
            task_id,
            props,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_infrastructure_fix_lists_the_issues_of_its_stores() {
        let issue = Uuid::new_v4().to_string();
        let fix = json!({
            "groupId": "g1",
            "request": "Turn on access logging.",
            "stores": [
                { "name": "exports", "issueId": issue },
                { "name": "", "issueId": "skipped" },
                { "issueId": "nameless" },
            ],
        });
        assert_eq!(infrastructure_fix_issue_ids(Some(&fix)), vec![issue]);
        // Not one: no group, no request, or no store.
        let mut no_request = fix.clone();
        no_request["request"] = json!("   ");
        assert!(infrastructure_fix_issue_ids(Some(&no_request)).is_empty());
        assert!(infrastructure_fix_issue_ids(Some(&json!({ "stores": [] }))).is_empty());
        assert!(infrastructure_fix_issue_ids(None).is_empty());
    }

    #[test]
    fn a_telemetry_fix_lists_its_leaks_issues_then_its_own_each_once() {
        let (a, b) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        let leak = |issue: &str| {
            json!({ "issueId": issue, "dataTypeId": "email-address", "location": "body",
                    "signal": "Logs", "handling": "CallSite" })
        };
        let fix = json!({
            "serviceId": "svc",
            "request": "Stop writing emails.",
            "leaks": [leak(&a.to_uppercase()), leak(&a), { "issueId": b, "signal": "Logs" }],
            "issues": [{ "issueId": b, "signal": "Spans" }, { "issueId": "x", "signal": "Gossip" }],
        });
        assert_eq!(telemetry_leak_fix_issue_ids(Some(&fix)), vec![a, b]);
        let no_leak = json!({ "serviceId": "svc", "request": "r", "leaks": [{ "issueId": "z" }] });
        assert!(telemetry_leak_fix_issue_ids(Some(&no_leak)).is_empty());
    }

    #[test]
    fn statuses_are_counted_open_and_fixed() {
        assert_eq!(
            count_of(["Open", "Resolved", "Open", "Muted"].into_iter()),
            Counts {
                all: 4,
                open: 2,
                fixed: 1
            }
        );
    }
}
