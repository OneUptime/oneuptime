//! What every setup action reads and makes as the person (Node's `Toolbox/SetupTools`
//! helpers): the project's rows through the app's service, the statuses and severities a new
//! monitor's criteria name, the language its words are written in, what a monitor costs on the
//! Free plan, and a create whose name is numbered when the project requires unique names.

use ou_db_pg::{find_table, CreateBy, DbError, PlanType};
use serde_json::{json, Map, Value};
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

/// `name`, numbered as a create that finds it taken numbers it (`getNumberedName`).
pub fn numbered_name(name: &str, number: u32) -> String {
    if number <= 1 {
        return name.to_string();
    }
    format!("{} {number}", name.trim())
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
        data.insert("name".to_string(), json!(numbered_name(&base_name, number)));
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
    fn a_taken_name_is_numbered_from_two() {
        assert_eq!(numbered_name("example.com", 1), "example.com");
        assert_eq!(numbered_name("example.com", 2), "example.com 2");
        assert_eq!(numbered_name(" example.com ", 3), "example.com 3");
    }
}
