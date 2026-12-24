//! The hooks of a cloud cost report (`CloudCostReportService`): what it is
//! of, its period and basis, its recipients and when it goes out are checked
//! as they are written, and its next send is worked out from its schedule
//! on create and whenever the schedule changes or the report is turned on -
//! the time the report job sends it at (`report_schedule`).
//!
//! Addresses outside the project and Slack or Microsoft Teams channels are
//! set by a Cloud admin signed in to OneUptime, whom the report is read as
//! for them: the hooks keep who that was. Everyone who may change a report
//! may change the rest of it, and take some of them away (#18752).

use crate::js;
use crate::report_schedule::{self, ScheduleColumns};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    find_table, CreateBy, DbError, HeldPermissions, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, PgService, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;

/// Who may send a report outside the project
/// (`CLOUD_COST_REPORT_OUTSIDE_PERMISSIONS`).
pub const CLOUD_COST_REPORT_OUTSIDE_PERMISSIONS: [&str; 3] =
    ["ProjectOwner", "ProjectAdmin", "CloudAdmin"];
/// `CLOUD_COST_REPORT_OUTSIDE_REFUSAL`.
pub const CLOUD_COST_REPORT_OUTSIDE_REFUSAL: &str = "Only a Cloud admin can send a report outside the project: to an address that is not a project member's, or to a Slack or Microsoft Teams channel. Ask someone with Cloud Admin, Project Admin or Project Owner to add them.";
/// `CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL`.
pub const CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL: &str = "Addresses outside the project and channels are set by a Cloud admin signed in to OneUptime, so the report is read as that person. Set them from the Dashboard, or leave them out of this request.";
/// The most addresses a report goes to (`CLOUD_COST_REPORT_MAX_EMAIL_ADDRESSES`).
pub const CLOUD_COST_REPORT_MAX_EMAIL_ADDRESSES: usize = 25;
/// The most channels of a kind a report posts to (`CLOUD_COST_REPORT_MAX_CHANNELS`).
pub const CLOUD_COST_REPORT_MAX_CHANNELS: usize = 10;
/// What a report covers (`CloudCostReportScope`).
pub const CLOUD_COST_REPORT_SCOPES: [&str; 4] = ["AllAccounts", "Account", "CostGroup", "CostView"];
/// The days a report covers (`CloudCostReportPeriod`).
pub const CLOUD_COST_REPORT_PERIODS: [&str; 3] = ["LastWeek", "LastMonth", "MonthToDate"];
/// The costs a report adds up (`CloudCostBasis`).
pub const CLOUD_COST_BASES: [&str; 3] = ["billed", "amortized", "net"];
/// `getCloudCostReportIntervalProblem`'s refusal.
pub const CLOUD_COST_REPORT_INTERVAL_PROBLEM: &str = "A cost report goes out every week or every month: send recurringInterval with an intervalType of Week or Month.";

/// The lists of where a report goes outside the project.
const OUTSIDE_COLUMNS: [&str; 3] = [
    "emailAddresses",
    "slackChannelNames",
    "microsoftTeamsChannelNames",
];
/// The team its Microsoft Teams channels are in; empty for the connection's.
const TEAMS_TEAM_COLUMN: &str = "microsoftTeamsTeamName";
/// Who set them, kept by these hooks.
const OUTSIDE_SETTER_COLUMN: &str = "outsideRecipientsSetByUserId";
const SCOPE_ID_COLUMNS: [&str; 3] = ["cloudAccountId", "cloudCostViewId", "cloudCostGroupId"];

/// The column that names what a report of `scope` is of.
fn scope_column(scope: &str) -> Option<&'static str> {
    match scope {
        "Account" => Some("cloudAccountId"),
        "CostView" => Some("cloudCostViewId"),
        "CostGroup" => Some("cloudCostGroupId"),
        _ => None,
    }
}

fn is_scope(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|scope| CLOUD_COST_REPORT_SCOPES.contains(&scope))
}

/// Whether JavaScript's `value === undefined || value === null || value === ""`.
fn is_unset(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("")
}

/// `CallerPermission.holdsAnyOf`: whether the caller holds one of `accepted`
/// in `project_id`, and no block on any of them takes it away.
pub fn holds_any_of(props: &InteractionProps, project_id: &str, accepted: &[&str]) -> bool {
    let access = props.tenant_access(project_id);
    let rows = access
        .map(|access| access.permissions.clone())
        .unwrap_or_default();
    let globals = if access.is_some_and(|access| access.is_sso_sign_in_awaited) {
        Vec::new()
    } else {
        props
            .user_global_access_permission
            .as_ref()
            .map(|global| global.global_permissions.clone())
            .unwrap_or_default()
    };
    let held = HeldPermissions::from_rows(&rows, &globals);
    held.find_table_wide_block(accepted).is_none() && held.is_granted_any(accepted, None)
}

/// `CallerPermission.isProjectMember`: whether the caller is in the project
/// and not still to sign in with its SSO.
pub fn is_project_member(props: &InteractionProps, project_id: &str) -> bool {
    props
        .tenant_access(project_id)
        .is_some_and(|access| !access.is_sso_sign_in_awaited)
}

/// `maySendOutside`: OneUptime, a master admin, or a Cloud admin of the
/// project.
pub fn may_send_outside(props: &InteractionProps, project_id: &str) -> bool {
    props.is_root
        || props.is_master_admin
        || holds_any_of(props, project_id, &CLOUD_COST_REPORT_OUTSIDE_PERMISSIONS)
}

/// The address `value` is, trimmed and in lower case
/// (`toCloudCostReportEmailAddress`), or `None`.
pub fn to_email_address(value: &Value) -> Option<String> {
    let address = js::trim(value.as_str()?).to_lowercase();
    let is_refused = |c: char| js::is_space(c) || "@<>(),;:\"[]".contains(c);
    let (local, domain) = address.split_once('@')?;
    let fits = !local.is_empty()
        && !local.chars().any(is_refused)
        && !domain.chars().any(is_refused)
        && domain
            .char_indices()
            .any(|(at, c)| c == '.' && at > 0 && at + 1 < domain.len());
    (fits && js::length(&address) <= 254).then_some(address)
}

/// `readCloudCostReportEmailAddresses`: a list of addresses, or the
/// addresses of a text between spaces, commas and semicolons - each checked,
/// each once, at most 25.
pub fn read_email_addresses(value: &Value) -> Result<Vec<String>, DbError> {
    if is_unset(Some(value)) {
        return Ok(Vec::new());
    }
    let items: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        Value::String(text) => text
            .split(|c: char| js::is_space(c) || c == ',' || c == ';')
            .map(|item| Value::String(item.to_string()))
            .collect(),
        other => vec![other.clone()],
    };
    let mut addresses: Vec<String> = Vec::new();
    for item in &items {
        if item.as_str().is_some_and(|text| js::trim(text).is_empty()) {
            continue;
        }
        let Some(address) = to_email_address(item) else {
            let written = js::to_string(item);
            return Err(DbError::BadData(format!(
                "\"{}\" is not an email address. Write each address as name@example.com.",
                js::slice(&written, 100)
            )));
        };
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    if addresses.len() > CLOUD_COST_REPORT_MAX_EMAIL_ADDRESSES {
        return Err(DbError::BadData(format!(
            "A report goes to at most {CLOUD_COST_REPORT_MAX_EMAIL_ADDRESSES} addresses. Send it to a team instead, or to a mailing list's address."
        )));
    }
    Ok(addresses)
}

/// `readCloudCostReportChannelNames`: a list of channels, or the channels
/// between the commas of a text - each trimmed, each once whatever its case
/// or its `#`, at most 200 characters, at most 10.
pub fn read_channel_names(value: &Value, what: &str) -> Result<Vec<String>, DbError> {
    if is_unset(Some(value)) {
        return Ok(Vec::new());
    }
    let written: Vec<&str> = match value {
        Value::String(text) => text.split(',').collect(),
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut names: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for name in written
        .into_iter()
        .map(js::trim)
        .filter(|name| !name.is_empty())
    {
        let key = channel_key(name);
        if key.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        names.push(js::slice(name, 200).to_string());
    }
    if names.len() > CLOUD_COST_REPORT_MAX_CHANNELS {
        return Err(DbError::BadData(format!(
            "A report posts to at most {CLOUD_COST_REPORT_MAX_CHANNELS} {what}."
        )));
    }
    Ok(names)
}

/// What tells a channel apart from another: its name, whatever its case or its `#`.
fn channel_key(name: &str) -> String {
    name.strip_prefix('#').unwrap_or(name).to_lowercase()
}

fn strings(values: Vec<String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

/// `normalizeRecipients`: the addresses and channels a write sets, read as
/// a report keeps them.
pub fn normalize_recipients(data: &mut Map<String, Value>) -> Result<(), DbError> {
    if let Some(value) = data.get("emailAddresses") {
        let addresses = read_email_addresses(value)?;
        data.insert("emailAddresses".to_string(), strings(addresses));
    }
    if let Some(value) = data.get("slackChannelNames") {
        let names = read_channel_names(value, "Slack channels")?;
        data.insert("slackChannelNames".to_string(), strings(names));
    }
    if let Some(value) = data.get("microsoftTeamsChannelNames") {
        let names = read_channel_names(value, "Microsoft Teams channels")?;
        data.insert("microsoftTeamsChannelNames".to_string(), strings(names));
    }
    if let Some(Value::String(team)) = data.get("microsoftTeamsTeamName") {
        let team = js::trim(team);
        let team = if team.is_empty() {
            Value::Null
        } else {
            Value::String(team.to_string())
        };
        data.insert("microsoftTeamsTeamName".to_string(), team);
    }
    Ok(())
}

/// `normalizeScope`: what a report is of, and the one column that names it,
/// the others cleared when the scope is written. Only a report of a cost
/// view sends each group's team its own section.
pub fn normalize_scope(
    data: &mut Map<String, Value>,
    stored: Option<&PgRow>,
) -> Result<(), DbError> {
    let sent_scope = data.get("scope").cloned();
    let writes_scope = sent_scope.is_some() || stored.is_none();
    let scope = sent_scope
        .clone()
        .or_else(|| stored.and_then(|stored| stored.get("scope").cloned()));
    if is_unset(scope.as_ref()) {
        if writes_scope {
            data.insert(
                "scope".to_string(),
                Value::String("AllAccounts".to_string()),
            );
        }
    } else if !is_scope(scope.as_ref()) {
        return Err(DbError::BadData(
            "Send scope as AllAccounts, Account, CostGroup or CostView.".to_string(),
        ));
    }
    let effective = if is_scope(data.get("scope")) {
        data.get("scope")
            .and_then(Value::as_str)
            .unwrap_or("AllAccounts")
            .to_string()
    } else if let Some(scope) = stored
        .and_then(|stored| stored.get("scope"))
        .filter(|scope| is_scope(Some(scope)))
        .and_then(Value::as_str)
    {
        scope.to_string()
    } else {
        "AllAccounts".to_string()
    };
    let column = scope_column(&effective);
    if let Some(column) = column {
        let value = match data.get(column) {
            Some(value) => Some(value.clone()),
            None => stored.and_then(|stored| stored.get(column).cloned()),
        };
        if is_unset(value.as_ref()) {
            return Err(DbError::BadData(
                match effective.as_str() {
                    "Account" => "A report of one account needs its account: send cloudAccountId.",
                    "CostView" => "A report of a cost view needs its view: send cloudCostViewId.",
                    _ => "A report of a cost group needs its group: send cloudCostGroupId.",
                }
                .to_string(),
            ));
        }
    }
    if writes_scope {
        for other in SCOPE_ID_COLUMNS {
            if Some(other) != column {
                data.insert(other.to_string(), Value::Null);
            }
        }
    }
    let is_view = effective == "CostView";
    if data.get("isSentToGroupTeams") == Some(&Value::Bool(true)) && !is_view {
        return Err(DbError::BadData(
            "Only a report of a cost view sends each group's team its own section.".to_string(),
        ));
    }
    if writes_scope && !is_view && !data.contains_key("isSentToGroupTeams") {
        data.insert("isSentToGroupTeams".to_string(), Value::Bool(false));
    }
    Ok(())
}

/// `normalizePeriodAndBasis`: a period of last week, last month or the
/// month to date (last week when cleared), and a cost basis, or none for the
/// project's.
pub fn normalize_period_and_basis(data: &mut Map<String, Value>) -> Result<(), DbError> {
    if let Some(period) = data.get("period") {
        if is_unset(Some(period)) {
            data.insert("period".to_string(), Value::String("LastWeek".to_string()));
        } else if !period
            .as_str()
            .is_some_and(|period| CLOUD_COST_REPORT_PERIODS.contains(&period))
        {
            return Err(DbError::BadData(
                "Send period as LastWeek, LastMonth or MonthToDate.".to_string(),
            ));
        }
    }
    if let Some(basis) = data.get("costBasis") {
        if is_unset(Some(basis)) {
            data.insert("costBasis".to_string(), Value::Null);
        } else if !basis
            .as_str()
            .is_some_and(|basis| CLOUD_COST_BASES.contains(&basis))
        {
            return Err(DbError::BadData(
                "Send costBasis as billed, amortized or net, or leave it out for the project's."
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// The columns that say where a report goes outside the project.
fn outside_columns() -> impl Iterator<Item = &'static str> {
    OUTSIDE_COLUMNS.into_iter().chain([TEAMS_TEAM_COLUMN])
}

fn touches_outside_recipients(data: &Map<String, Value>) -> bool {
    outside_columns().any(|column| data.contains_key(column))
}

/// Where `report` goes outside the project: each address, and each channel - one of Microsoft
/// Teams with its team, as another team's is another channel.
fn outside_recipients(report: &Map<String, Value>) -> BTreeSet<(&'static str, String)> {
    let team = report
        .get(TEAMS_TEAM_COLUMN)
        .and_then(Value::as_str)
        .map(js::trim)
        .unwrap_or_default();
    let mut recipients = BTreeSet::new();
    for column in OUTSIDE_COLUMNS {
        let names = report.get(column).and_then(Value::as_array);
        for name in names.into_iter().flatten().filter_map(Value::as_str) {
            let name = js::trim(name);
            let recipient = match column {
                "emailAddresses" => name.to_lowercase(),
                "slackChannelNames" => channel_key(name),
                _ => format!("{} in {team}", channel_key(name)),
            };
            recipients.insert((column, recipient));
        }
    }
    recipients
}

/// `checkOutsideRecipients` of a new report: one that names addresses or
/// channels is a Cloud admin's, signed in, who is kept as the person the
/// report is read as for them.
pub fn check_outside_recipients(
    write: &mut Map<String, Value>,
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DbError> {
    if let Some(value) = outside_recipients_setter(write, None, props, project_id)? {
        write.insert(OUTSIDE_SETTER_COLUMN.to_string(), value);
    }
    Ok(())
}

/// Whom `write` leaves as the person who set a report's addresses and
/// channels, `None` when that stays as it is. What it adds to those of the
/// report as `stored` takes a Cloud admin, signed in, who is that person from
/// then on; sent as they were, as the Dashboard sends them with every change,
/// or with some taken away, they stay whose they were. With none left they
/// are nobody's.
fn outside_recipients_setter(
    write: &Map<String, Value>,
    stored: Option<&PgRow>,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Option<Value>, DbError> {
    if !touches_outside_recipients(write) {
        return Ok(None);
    }
    let mut report = stored.cloned().unwrap_or_default();
    let before = outside_recipients(&report);
    for column in outside_columns() {
        if let Some(value) = write.get(column) {
            report.insert(column.to_string(), value.clone());
        }
    }
    let after = outside_recipients(&report);
    if after.is_empty() {
        return Ok(Some(Value::Null));
    }
    if props.is_root || after.is_subset(&before) {
        return Ok(None);
    }
    let Some(user_id) = props.user_id.clone() else {
        return Err(DbError::NotAuthorized(
            CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL.to_string(),
        ));
    };
    if !may_send_outside(props, project_id) {
        return Err(DbError::NotAuthorized(
            CLOUD_COST_REPORT_OUTSIDE_REFUSAL.to_string(),
        ));
    }
    Ok(Some(Value::String(user_id)))
}

/// The Cloud admin who saves a report's addresses and channels again as they
/// were, when nobody is known to have set them or the person who did may no
/// longer send outside the project: the page asks for just that, as they get
/// no report until then. `None` while that person may.
async fn outside_recipients_saver(
    service: &PgService,
    stored: &PgRow,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Option<Value>, DbError> {
    let Some(user_id) = props.user_id.clone() else {
        return Ok(None);
    };
    if props.is_root || !may_send_outside(props, project_id) {
        return Ok(None);
    }
    if let Some(setter) = id_text(stored.get(OUTSIDE_SETTER_COLUMN)) {
        if person_may_send_outside(service, project_id, &setter).await? {
            return Ok(None);
        }
    }
    Ok(Some(Value::String(user_id)))
}

/// [`may_send_outside`] of a person who is not the one asking, by what their
/// teams in the project grant and block now.
async fn person_may_send_outside(
    service: &PgService,
    project_id: &str,
    user_id: &str,
) -> Result<bool, DbError> {
    let memberships = rows_of(
        service,
        "TeamMember",
        json!({"projectId": project_id, "userId": user_id, "hasAcceptedInvitation": true}),
        json!({"teamId": true}),
    )
    .await?;
    let teams: Vec<String> = memberships
        .iter()
        .filter_map(|membership| id_text(membership.get("teamId")))
        .collect();
    if teams.is_empty() {
        return Ok(false);
    }
    let rows = rows_of(
        service,
        "TeamPermission",
        json!({
            "projectId": project_id,
            "teamId": {"_type": "Includes", "value": teams},
            "permission": {"_type": "Includes", "value": CLOUD_COST_REPORT_OUTSIDE_PERMISSIONS},
        }),
        json!({"permission": true, "isBlockPermission": true, "labels": {"_id": true}}),
    )
    .await?;
    let permissions = rows
        .iter()
        .filter_map(|row| {
            let labels = row.get("labels").and_then(Value::as_array);
            Some(UserPermission {
                label_ids: labels
                    .into_iter()
                    .flatten()
                    .filter_map(|label| id_text(Some(label)))
                    .collect(),
                is_block_permission: row.get("isBlockPermission") == Some(&Value::Bool(true)),
                ..UserPermission::allow(row.get("permission")?.as_str()?)
            })
        })
        .collect();
    let mut person = InteractionProps::for_user(user_id, Some(project_id));
    person.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    Ok(may_send_outside(&person, project_id))
}

/// The rows of `table` that `query` names, read as OneUptime.
async fn rows_of(
    service: &PgService,
    table: &str,
    query: Value,
    select: Value,
) -> Result<Vec<PgRow>, DbError> {
    let table = find_table(table)
        .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
    let found = service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            select.as_object(),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// `getCloudCostReportIntervalProblem`: a report goes out weekly or monthly.
pub fn interval_problem(value: Option<&Value>) -> Option<&'static str> {
    match report_schedule::to_recurring(value)?.interval_type {
        report_schedule::IntervalType::Week | report_schedule::IntervalType::Month => None,
        _ => Some(CLOUD_COST_REPORT_INTERVAL_PROBLEM),
    }
}

/// A row's id or a write's, as text.
fn id_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) => Some(id.clone()),
        Value::Object(object) => object
            .get("value")
            .or_else(|| object.get("_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

/// The hooks of `CloudCostReport`.
#[derive(Debug, Clone, Default)]
pub struct CloudCostReportHooks {
    postgres: Option<PgPool>,
}

impl CloudCostReportHooks {
    /// Hooks that read a creator's time zone through `postgres`, when there
    /// is one.
    pub const fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }
}

#[async_trait]
impl ModelHooks for CloudCostReportHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_text(create_by.data.get("projectId"))
            .or_else(|| create_by.props.tenant_id.clone())
            .ok_or_else(|| DbError::BadData("A cost report needs its project.".to_string()))?;
        let name = create_by.data.get("name");
        if js::is_falsy(name) || js::trim(&name.map(js::to_string).unwrap_or_default()).is_empty() {
            return Err(DbError::BadData(
                "Name the report: its emails' subject.".to_string(),
            ));
        }
        let data = &mut create_by.data;
        normalize_scope(data, None)?;
        normalize_period_and_basis(data)?;
        if !data.contains_key("period") {
            data.insert("period".to_string(), Value::String("LastWeek".to_string()));
        }
        normalize_recipients(data)?;
        check_outside_recipients(data, &create_by.props, &project_id)?;
        let problem = {
            let write = ScheduleColumns::of(data);
            report_schedule::write_problem(&write)
                .or_else(|| interval_problem(write.recurring_interval))
        };
        if let Some(problem) = problem {
            return Err(DbError::BadData(problem.to_string()));
        }
        data.remove("nextSendAt");
        let creator_timezone = if report_schedule::to_timezone(data.get("timezone")).is_some() {
            None
        } else {
            report_schedule::creator_timezone(self.postgres.as_ref(), &create_by.props)
                .await?
                .map(Value::String)
        };
        let data = &mut create_by.data;
        let write = report_schedule::create_write(
            &ScheduleColumns::of(data),
            Utc::now(),
            creator_timezone.as_ref(),
        );
        write.apply(data);
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize_period_and_basis(&mut update_by.data)?;
        normalize_recipients(&mut update_by.data)?;
        let data = &update_by.data;
        let touches_scope = data.contains_key("scope")
            || data.contains_key("isSentToGroupTeams")
            || SCOPE_ID_COLUMNS
                .iter()
                .any(|column| data.contains_key(*column));
        let (is_reschedule, problem) = {
            let write = ScheduleColumns::of(data);
            (
                report_schedule::is_reschedule_write(&write) && write.next_send_at.is_none(),
                report_schedule::write_problem(&write)
                    .or_else(|| interval_problem(write.recurring_interval)),
            )
        };
        if !touches_scope && !touches_outside_recipients(data) && !is_reschedule {
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(problem) = problem {
            return Err(DbError::BadData(problem.to_string()));
        }
        let select: Map<String, Value> = [
            "_id",
            "projectId",
            "scope",
            "cloudAccountId",
            "cloudCostViewId",
            "cloudCostGroupId",
            "recurringInterval",
            "sendFirstReportAt",
            "nextSendAt",
            "isEnabled",
            "timezone",
            OUTSIDE_SETTER_COLUMN,
        ]
        .into_iter()
        .chain(outside_columns())
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
        let reports = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let Some(stored) = reports.into_iter().next() else {
            return Ok(OnUpdate::new(update_by));
        };
        let project_id =
            id_text(stored.get("projectId")).or_else(|| update_by.props.tenant_id.clone());
        if touches_scope {
            normalize_scope(&mut update_by.data, Some(&stored))?;
        }
        if let Some(project_id) = project_id {
            let (write, props) = (&update_by.data, &update_by.props);
            let mut setter = outside_recipients_setter(write, Some(&stored), props, &project_id)?;
            if setter.is_none() && touches_outside_recipients(write) {
                setter = outside_recipients_saver(ctx.service, &stored, props, &project_id).await?;
            }
            if let Some(setter) = setter {
                update_by
                    .server_set_columns
                    .insert(OUTSIDE_SETTER_COLUMN.to_string(), setter);
            }
        }
        if is_reschedule {
            let next_send_at = report_schedule::update_write(
                &ScheduleColumns::of(&update_by.data),
                &ScheduleColumns::of(&stored),
                Utc::now(),
            )
            .next_send_at;
            if let Some(next_send_at) = next_send_at {
                update_by.server_set_columns.insert(
                    "nextSendAt".to_string(),
                    report_schedule::date_value(next_send_at),
                );
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

    fn member(permissions: &[UserPermission]) -> InteractionProps {
        let mut props =
            InteractionProps::for_user("22222222-2222-4222-8222-222222222222", Some(PROJECT));
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: permissions.to_vec(),
                ..UserTenantAccessPermission::default()
            },
        );
        props
    }

    fn grant(permission: &str) -> UserPermission {
        UserPermission::allow(permission)
    }

    #[test]
    fn addresses_are_read_from_a_list_or_a_text_each_once() -> Result<(), DbError> {
        assert_eq!(
            read_email_addresses(&json!(
                " Ops@Example.com; finance@example.com,ops@example.com "
            ))?,
            vec!["ops@example.com", "finance@example.com"]
        );
        assert_eq!(
            read_email_addresses(&json!(["a@b.co", " "]))?,
            vec!["a@b.co"]
        );
        assert_eq!(read_email_addresses(&json!(null))?, Vec::<String>::new());
        assert_eq!(
            read_email_addresses(&json!(["ops@example"])),
            Err(DbError::BadData(
                "\"ops@example\" is not an email address. Write each address as name@example.com."
                    .to_string()
            ))
        );
        let many: Vec<String> = (0..26).map(|n| format!("p{n}@example.com")).collect();
        assert!(matches!(
            read_email_addresses(&json!(many)),
            Err(DbError::BadData(_))
        ));
        assert_eq!(to_email_address(&json!("a@.b")), None);
        assert_eq!(to_email_address(&json!("a@b.")), None);
        assert_eq!(to_email_address(&json!("a b@c.d")), None);
        Ok(())
    }

    #[test]
    fn channels_are_each_kept_once_whatever_their_case_or_hash() -> Result<(), DbError> {
        assert_eq!(
            read_channel_names(&json!("#costs, Costs ,finance,,"), "Slack channels")?,
            vec!["#costs", "finance"]
        );
        let many: Vec<String> = (0..11).map(|n| format!("c{n}")).collect();
        assert_eq!(
            read_channel_names(&json!(many), "Slack channels"),
            Err(DbError::BadData(
                "A report posts to at most 10 Slack channels.".to_string()
            ))
        );
        Ok(())
    }

    #[test]
    fn a_report_is_of_one_thing_named_by_its_column() -> Result<(), DbError> {
        let mut data =
            row(json!({"scope": "Account", "cloudAccountId": "a", "cloudCostViewId": "v"}));
        normalize_scope(&mut data, None)?;
        assert_eq!(data.get("cloudCostViewId"), Some(&Value::Null));
        assert_eq!(data.get("cloudCostGroupId"), Some(&Value::Null));
        assert_eq!(data.get("isSentToGroupTeams"), Some(&json!(false)));
        let mut data = row(json!({}));
        normalize_scope(&mut data, None)?;
        assert_eq!(data.get("scope"), Some(&json!("AllAccounts")));
        let mut data = row(json!({"scope": "CostView"}));
        assert_eq!(
            normalize_scope(&mut data, None),
            Err(DbError::BadData(
                "A report of a cost view needs its view: send cloudCostViewId.".to_string()
            ))
        );
        let mut data = row(json!({"isSentToGroupTeams": true}));
        let stored = row(json!({"scope": "Account", "cloudAccountId": "a"}));
        assert_eq!(
            normalize_scope(&mut data, Some(&stored)),
            Err(DbError::BadData(
                "Only a report of a cost view sends each group's team its own section.".to_string()
            ))
        );
        let mut data = row(json!({"scope": "Everything"}));
        assert!(matches!(
            normalize_scope(&mut data, None),
            Err(DbError::BadData(_))
        ));
        Ok(())
    }

    #[test]
    fn a_period_and_a_basis_are_checked() -> Result<(), DbError> {
        let mut data = row(json!({"period": "", "costBasis": ""}));
        normalize_period_and_basis(&mut data)?;
        assert_eq!(data.get("period"), Some(&json!("LastWeek")));
        assert_eq!(data.get("costBasis"), Some(&Value::Null));
        let mut data = row(json!({"period": "LastYear"}));
        assert!(matches!(
            normalize_period_and_basis(&mut data),
            Err(DbError::BadData(_))
        ));
        let mut data = row(json!({"costBasis": "list"}));
        assert!(matches!(
            normalize_period_and_basis(&mut data),
            Err(DbError::BadData(_))
        ));
        Ok(())
    }

    #[test]
    fn only_a_cloud_admin_signed_in_sends_a_report_outside_the_project() -> Result<(), DbError> {
        let admin = member(&[grant("CloudAdmin")]);
        let mut write = row(json!({"emailAddresses": ["cfo@example.com"]}));
        check_outside_recipients(&mut write, &admin, PROJECT)?;
        assert_eq!(
            write.get("outsideRecipientsSetByUserId"),
            Some(&json!("22222222-2222-4222-8222-222222222222"))
        );
        let viewer = member(&[grant("CloudViewer")]);
        let mut write = row(json!({"slackChannelNames": ["costs"]}));
        assert_eq!(
            check_outside_recipients(&mut write, &viewer, PROJECT),
            Err(DbError::NotAuthorized(
                CLOUD_COST_REPORT_OUTSIDE_REFUSAL.to_string()
            ))
        );
        let mut blocked_admin = member(&[grant("CloudAdmin")]);
        if let Some(access) = blocked_admin.user_tenant_access_permission.get_mut(PROJECT) {
            access.permissions.push(UserPermission::block("CloudAdmin"));
        }
        let mut write = row(json!({"slackChannelNames": ["costs"]}));
        assert!(check_outside_recipients(&mut write, &blocked_admin, PROJECT).is_err());
        let mut key = admin.clone();
        key.user_id = None;
        let mut write = row(json!({"microsoftTeamsChannelNames": ["costs"]}));
        assert_eq!(
            check_outside_recipients(&mut write, &key, PROJECT),
            Err(DbError::NotAuthorized(
                CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL.to_string()
            ))
        );
        // Taking them all away forgets who set them, whoever asks.
        let mut write = row(json!({"emailAddresses": []}));
        check_outside_recipients(&mut write, &viewer, PROJECT)?;
        assert_eq!(
            write.get("outsideRecipientsSetByUserId"),
            Some(&Value::Null)
        );
        Ok(())
    }

    #[test]
    fn only_what_a_write_adds_takes_a_cloud_admin() -> Result<(), DbError> {
        let stored = json!({
            "emailAddresses": ["cfo@example.com", "books@example.com"],
            "slackChannelNames": ["#costs"],
            "microsoftTeamsChannelNames": ["Finance"],
            "microsoftTeamsTeamName": "Engineering",
        });
        let setter_after = |write: &Value, props: &InteractionProps| {
            outside_recipients_setter(
                &row(write.clone()),
                Some(&row(stored.clone())),
                props,
                PROJECT,
            )
        };
        let editor = member(&[grant("EditCloudResource")]);
        let admin = member(&[grant("CloudAdmin")]);
        let mut key = admin.clone();
        key.user_id = None;
        // As they were, as the Dashboard sends them, and with some taken away.
        for write in [
            stored.clone(),
            json!({"name": "Costs of the week"}),
            json!({"emailAddresses": ["books@example.com", "CFO@example.com"],
                "slackChannelNames": ["Costs"]}),
            json!({"microsoftTeamsChannelNames": ["finance"],
                "microsoftTeamsTeamName": " Engineering "}),
            json!({"emailAddresses": []}),
            json!({"emailAddresses": ["cfo@example.com"], "slackChannelNames": [],
                "microsoftTeamsChannelNames": []}),
        ] {
            for person in [&editor, &admin, &key] {
                assert_eq!(setter_after(&write, person)?, None, "{write}");
            }
        }
        let none = json!({"emailAddresses": [], "slackChannelNames": [],
            "microsoftTeamsChannelNames": []});
        for person in [&editor, &admin, &key] {
            assert_eq!(setter_after(&none, person)?, Some(Value::Null));
        }
        // One more, one in another's place, and the same channel in another team.
        for write in [
            json!({"emailAddresses": ["cfo@example.com", "press@example.com"]}),
            json!({"emailAddresses": [], "slackChannelNames": ["#everyone"]}),
            json!({"microsoftTeamsTeamName": "Everyone"}),
            json!({"microsoftTeamsTeamName": null}),
        ] {
            let refused = |message: &str| Err(DbError::NotAuthorized(message.to_string()));
            assert_eq!(
                setter_after(&write, &editor),
                refused(CLOUD_COST_REPORT_OUTSIDE_REFUSAL),
                "{write}"
            );
            assert_eq!(
                setter_after(&write, &key),
                refused(CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL),
                "{write}"
            );
            let setter = json!("22222222-2222-4222-8222-222222222222");
            assert_eq!(setter_after(&write, &admin)?, Some(setter), "{write}");
        }
        Ok(())
    }

    #[test]
    fn a_report_goes_out_weekly_or_monthly() {
        let daily =
            json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": 1}});
        assert_eq!(
            interval_problem(Some(&daily)),
            Some(CLOUD_COST_REPORT_INTERVAL_PROBLEM)
        );
        let monthly =
            json!({"_type": "Recurring", "value": {"intervalType": "Month", "intervalCount": 1}});
        assert_eq!(interval_problem(Some(&monthly)), None);
        assert_eq!(interval_problem(None), None);
    }
}
