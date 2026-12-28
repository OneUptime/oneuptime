//! What every setup action reads and makes as the person (Node's `Toolbox/SetupTools`
//! helpers): the project's rows through the app's service, the statuses and severities a new
//! monitor's criteria name, the language its words are written in, what a monitor costs on the
//! Free plan, and a create whose name is numbered when the project requires unique names.

use ou_db_pg::unique_constraints::numbered_name as bounded_numbered_name;
use ou_db_pg::{find_column, find_table, CreateBy, DbError, InteractionProps, PlanType};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

use super::monitor_records::{
    pick_website_monitor_seeds, SeedSeverity, SeedStatus, WebsiteMonitorSeeds,
};
use super::words::{text, Sentence};
use super::{ActionFailure, SetupActionContext};

/// The most of a project's statuses and severities a read takes (`LIMIT_PER_PROJECT`).
pub const LIMIT_PER_PROJECT: u32 = 10_000;

/// `AI_ACTION_LINES.monitorBilledOnFreePlan`.
const MONITOR_BILLED_ON_FREE_PLAN: &str =
    "On the Free plan, this monitor is billed as you use it, at {{price}} a month.";
/// What a monitor costs a month on the Free plan (`ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH`).
const ACTIVE_MONITOR_PRICE: &str = "$1";

/// How many names a create tries, its own included, before it gives up (`FREE_NAME_ATTEMPTS`).
const FREE_NAME_ATTEMPTS: u32 = 10;

/// An id a read row holds.
pub fn row_id(row: &Map<String, Value>, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// A boolean a read row holds; false when it holds none.
pub fn row_flag(row: &Map<String, Value>, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool).unwrap_or(false)
}

/// Where a test page offer sends a page (`SetupTestPageTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestPageTarget {
    /// A test page to the person themselves: a monitor they own, their ladder.
    SelfTarget,
    /// A test page to the policy just made or changed: its people.
    Policy,
}

/// What the model is told of a test page offer (`getTestPageOfferForModel`).
pub fn test_page_offer(ctx: &SetupActionContext, target: TestPageTarget) -> &'static str {
    match (ctx.is_outside_chat, target) {
        (false, TestPageTarget::SelfTarget) => {
            "Under your answer the person can send themselves a test page; offer it in one sentence and never say one was sent."
        }
        (false, TestPageTarget::Policy) => {
            "Under your answer the person can test the policy with a test page; offer it in one sentence and never say one was sent."
        }
        (true, TestPageTarget::SelfTarget) => {
            "To check that a page reaches them, the person can send themselves one: Send me a test page, under User Settings > Notification Methods in OneUptime. No test page was sent."
        }
        (true, TestPageTarget::Policy) => {
            "To check that the policy reaches its people, On-Call > Readiness in OneUptime sends each of them a test page. No test page was sent."
        }
    }
}

/// What the model is told of a missing phone number or mobile app (`getMissingMethodAdviceForModel`).
pub fn missing_method_advice(ctx: &SetupActionContext) -> &'static str {
    if ctx.is_outside_chat {
        "If the details say a phone number or the app is missing, tell the person to add and verify it under User Settings > Notification Methods in OneUptime."
    } else {
        "If the approval card said a phone number or the app is missing, tell the person to add and verify it in Notification Methods, and end with that page's citation (find_dashboard_page \"Notification Methods\")."
    }
}

/// The project's rows of `table`, read as the person with a custom nested `select`.
pub async fn read_as_person_with_select(
    ctx: &SetupActionContext,
    table: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
    sort: Option<(&str, &str)>,
    limit: u32,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let descriptor = find_table(table)
        .ok_or_else(|| DbError::Database(format!("the table {table} is not known")))?;
    let mut query = query;
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let sort = sort.map(|(column, order)| {
        let mut sort = Map::new();
        sort.insert(column.to_string(), json!(order));
        sort
    });
    let found = ctx
        .service
        .find_by(
            descriptor,
            query,
            Some(&select),
            sort.as_ref(),
            0,
            limit,
            &ctx.props,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// A member's account details read for memberships the person was permitted to see (`addMemberUsers`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberUserInfo {
    /// Display name, when set.
    pub name: Option<String>,
    /// Email address, when set.
    pub email: Option<String>,
}

/// Reads `{ name, email }` of `User` rows for ONLY the `TeamMember` IDs the caller could read
/// (`SetupPlan.addMemberUsers`). A caller's membership read may not be allowed to select the
/// `user` relation directly (`CurrentUser`), so we enrich only those already-authorized
/// membership rows as root inside `ctx.project_id`.
pub async fn read_member_users(
    ctx: &SetupActionContext,
    member_ids: &[Uuid],
) -> Result<HashMap<Uuid, MemberUserInfo>, DbError> {
    if member_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let Some(table) = find_table("TeamMember") else {
        return Ok(HashMap::new());
    };
    let ids: Vec<String> = member_ids.iter().map(Uuid::to_string).collect();
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = serde_json::from_value(json!({
        "_id": true,
        "user": { "_id": true, "name": true, "email": true }
    }))
    .unwrap_or_default();
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let mut out = HashMap::new();
    for row in found.rows {
        let Some(member_id) = row_id(&row, "_id") else {
            continue;
        };
        let Some(user) = row.get("user").and_then(Value::as_object) else {
            continue;
        };
        let name = user
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let email = user
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.insert(member_id, MemberUserInfo { name, email });
    }
    Ok(out)
}

/// Whether `text` is a valid email address, matching Node's `Email.isValid`.
pub fn is_valid_email(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return false;
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels.last().copied().unwrap_or_default();
    if tld.len() < 2 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// Whether this self-hosted server pages admin-added phone numbers before verification
/// (`GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications`). Always false on Cloud
/// (`ctx.billing_enabled`) and on read failure.
pub async fn allow_unverified_admin_phone_notifications(ctx: &SetupActionContext) -> bool {
    if ctx.billing_enabled {
        return false;
    }
    sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "allowUnverifiedAdminPhoneNotifications" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
    )
    .fetch_optional(&ctx.pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(false)
}

/// The project's rows of `table`, read as the person.
pub async fn read_as_person(
    ctx: &SetupActionContext,
    table: &str,
    query: Map<String, Value>,
    select: &[&str],
    sort: Option<(&str, &str)>,
    limit: u32,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let descriptor = find_table(table)
        .ok_or_else(|| DbError::Database(format!("the table {table} is not known")))?;
    let mut query = query;
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = select
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let sort = sort.map(|(column, order)| {
        let mut sort = Map::new();
        sort.insert(column.to_string(), json!(order));
        sort
    });
    let found = ctx
        .service
        .find_by(
            descriptor,
            query,
            Some(&select),
            sort.as_ref(),
            0,
            limit,
            &ctx.props,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The statuses and severities a new monitor's criteria name, read as the person and picked as
/// the guided setup picks them (`readWebsiteMonitorSeeds`, `readMonitorSeeds`); `None` when the
/// project lacks one.
pub async fn read_monitor_seeds(
    ctx: &SetupActionContext,
) -> Result<Option<WebsiteMonitorSeeds>, DbError> {
    let (statuses, incident_severities, alert_severities) = tokio::try_join!(
        read_as_person(
            ctx,
            "MonitorStatus",
            Map::new(),
            &["_id", "isOperationalState", "isOfflineState"],
            Some(("priority", "ASC")),
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "IncidentSeverity",
            Map::new(),
            &["_id", "name", "isArchived"],
            Some(("order", "ASC")),
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "AlertSeverity",
            Map::new(),
            &["_id", "isArchived"],
            Some(("order", "ASC")),
            LIMIT_PER_PROJECT,
        ),
    )?;
    let statuses: Vec<SeedStatus> = statuses
        .iter()
        .filter_map(|row| {
            Some(SeedStatus {
                id: row_id(row, "_id")?,
                is_operational_state: row_flag(row, "isOperationalState"),
                is_offline_state: row_flag(row, "isOfflineState"),
            })
        })
        .collect();
    let severities = |rows: &[Map<String, Value>]| -> Vec<SeedSeverity> {
        rows.iter()
            .filter_map(|row| {
                Some(SeedSeverity {
                    id: row_id(row, "_id")?,
                    is_archived: row_flag(row, "isArchived"),
                })
            })
            .collect()
    };
    Ok(pick_website_monitor_seeds(
        &statuses,
        &severities(&incident_severities),
        &severities(&alert_severities),
    ))
}

/// The language a setup's records are worded in (`readSetupRecordsLanguage`): the one the
/// request said, else the one saved on the person's account, else English.
pub async fn read_setup_records_language(ctx: &SetupActionContext) -> Option<String> {
    if let Some(language) = ctx.language {
        return Some(language.to_string());
    }
    let user_id = ctx.user_id()?;
    sqlx::query_scalar::<_, Option<String>>(r#"SELECT "language" FROM "User" WHERE "_id" = $1"#)
        .bind(user_id)
        .fetch_optional(&ctx.pool)
        .await
        .ok()
        .flatten()
        .flatten()
}

/// What a monitor adds to the bill on OneUptime Cloud's Free plan
/// (`describeMonitorPriceForPerson`); nothing on a plan that includes monitors, or an install
/// that does not bill.
pub fn describe_monitor_price(ctx: &SetupActionContext) -> Option<Sentence> {
    (ctx.billing_enabled && ctx.props.current_plan == Some(PlanType::Free)).then(|| {
        Sentence::of(
            MONITOR_BILLED_ON_FREE_PLAN,
            vec![("price", text(ACTIVE_MONITOR_PRICE))],
        )
    })
}

/// `name`, numbered as a create that finds it taken numbers it (`getNumberedName`), keeping
/// within `max_length` UTF-16 units when set.
pub fn numbered_name(name: &str, number: u32, max_length: Option<usize>) -> String {
    bounded_numbered_name(name, number, max_length)
}

/// Creates a `table` record of the project as the person, through the app's service, its name
/// numbered where the project requires unique names and another record has it
/// (`createWithFreeName`, `getNumbersTakenNameData`); `misc_data_props` go with the create.
pub async fn create_with_free_name(
    ctx: &SetupActionContext,
    table: &str,
    record: Map<String, Value>,
    misc_data_props: Map<String, Value>,
) -> Result<Map<String, Value>, ActionFailure> {
    let descriptor = find_table(table)
        .ok_or_else(|| ActionFailure::Failed(format!("the {table} table is not known")))?;
    let max_name_length = find_column(descriptor, "name")
        .and_then(|column| column.length)
        .and_then(|length| length.parse::<usize>().ok());
    let base_name = record
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut props = ctx.props.clone();
    props.tenant_id = Some(ctx.project_id.to_string());
    let mut number = 1;
    loop {
        let mut data = record.clone();
        data.insert(
            "name".to_string(),
            json!(numbered_name(&base_name, number, max_name_length)),
        );
        data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        let mut create = CreateBy::new(data, props.clone());
        create.misc_data_props = misc_data_props.clone();
        match ctx.service.create_with(descriptor, create).await {
            Ok(created) => return Ok(created.record),
            Err(DbError::NameTaken { .. }) if number < FREE_NAME_ATTEMPTS => number += 1,
            Err(error) => return Err(ActionFailure::from(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_is_numbered_from_two_and_keeps_column_width() {
        assert_eq!(numbered_name("example.com", 1, Some(100)), "example.com");
        assert_eq!(numbered_name("example.com", 2, Some(100)), "example.com 2");
        assert_eq!(
            numbered_name(" example.com ", 3, Some(100)),
            "example.com 3"
        );
        let full = "a".repeat(100);
        let second = numbered_name(&full, 2, Some(100));
        assert_eq!(second.encode_utf16().count(), 100);
        assert!(second.ends_with(" 2"));
        let tenth = numbered_name(&full, 10, Some(100));
        assert_eq!(tenth.encode_utf16().count(), 100);
        assert!(tenth.ends_with(" 10"));
    }

    #[test]
    fn email_validation_accepts_valid_and_rejects_malformed() {
        assert!(is_valid_email("ana@acme.com"));
        assert!(is_valid_email("  ben+ops@sub.example.co  "));
        assert!(!is_valid_email(""));
        assert!(!is_valid_email("Ana Lopez"));
        assert!(!is_valid_email("ana@localhost"));
        assert!(!is_valid_email("ana@.acme.com"));
        assert!(!is_valid_email("a..b@acme.com"));
    }
}
