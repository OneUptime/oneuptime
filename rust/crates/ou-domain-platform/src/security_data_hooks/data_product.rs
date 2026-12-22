//! `DataProductService`'s hooks (Node's `DataProductService.ts` at `9d77202ce4e`): data
//! products, named groups of watched tables with a freshness SLA. The SLA is checked as it is
//! saved - a time of day, a maximum age, or both - and a time is kept as `HH:MM`. The badge's
//! secret is made with the product. Its monitor and SLO are made and kept by the products'
//! sync, and deleted with it.

use super::common::{id_of, select, table};
use super::data_rows::{refuse_server_set_columns, root, rows_deleted};
use crate::data_observability::js::{js_string, js_trim};
use crate::data_observability::product_freshness::parse_time_of_day;
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PgRow, UpdateBy,
};
use ou_sandbox::js::value::string_to_number;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Minutes in a day (`MINUTES_PER_DAY`).
pub const MINUTES_PER_DAY: i64 = 24 * 60;

/// The least maximum age a product may promise: a table is read every five minutes
/// (`MIN_DATA_AGE_IN_MINUTES`).
pub const MIN_DATA_AGE_IN_MINUTES: i64 = 15;

/// The longest maximum age a product may promise: a week (`MAX_DATA_AGE_IN_MINUTES`).
pub const MAX_DATA_AGE_IN_MINUTES: i64 = 7 * MINUTES_PER_DAY;

/// The least a product's SLA target may be: what an SLO can track (`MIN_SLA_TARGET_PERCENTAGE`).
pub const MIN_SLA_TARGET_PERCENTAGE: f64 = 50.0;

/// The most a product's SLA target may be (`MAX_SLA_TARGET_PERCENTAGE`).
pub const MAX_SLA_TARGET_PERCENTAGE: f64 = 99.999;

/// A product's SLA target when it is given none (`DEFAULT_SLA_TARGET_PERCENTAGE`).
pub const DEFAULT_SLA_TARGET_PERCENTAGE: i64 = 99;

/// The fields of a product that make up its SLA (`SLA_FIELDS`).
const SLA_FIELDS: [&str; 3] = [
    "freshByTimeOfDay",
    "maxDataAgeInMinutes",
    "slaTargetPercentage",
];

/// `Number(value)`, as JavaScript reads a JSON value as a number.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_to_number(text),
        Value::Array(_) | Value::Object(_) => string_to_number(&js_string(value)),
    }
}

/// Whether a field of the SLA holds a value: neither absent, `null`, nor empty text.
fn holds(value: Option<&Value>) -> bool {
    !matches!(value, None | Some(Value::Null)) && value.and_then(Value::as_str) != Some("")
}

/// `getDataProductSlaError`: why a product's SLA cannot be saved as it is, or none when it
/// can.
pub fn data_product_sla_error(
    fresh_by_time_of_day: Option<&Value>,
    max_data_age_in_minutes: Option<&Value>,
    sla_target_percentage: Option<&Value>,
) -> Option<String> {
    let time = fresh_by_time_of_day.and_then(Value::as_str);
    let has_time = time.is_some_and(|time| !js_trim(time).is_empty());
    if has_time && parse_time_of_day(time).is_none() {
        return Some("Fresh By is a time of day in UTC, written HH:MM, such as 07:00.".to_string());
    }
    let has_max_age = holds(max_data_age_in_minutes);
    if let Some(max_age) = max_data_age_in_minutes.filter(|_| has_max_age) {
        let minutes = js_number(max_age);
        let is_integer = minutes.is_finite() && minutes.trunc() == minutes;
        if !is_integer
            || minutes < MIN_DATA_AGE_IN_MINUTES as f64
            || minutes > MAX_DATA_AGE_IN_MINUTES as f64
        {
            return Some(format!(
                "Maximum Data Age is a whole number of minutes, from {MIN_DATA_AGE_IN_MINUTES} to {MAX_DATA_AGE_IN_MINUTES} (a week)."
            ));
        }
    }
    if !has_time && !has_max_age {
        return Some(
            "A data product needs a freshness SLA: a time of day its data lands by, a maximum age, or both.".to_string(),
        );
    }
    if let Some(target) = sla_target_percentage.filter(|_| holds(sla_target_percentage)) {
        let target = js_number(target);
        if !target.is_finite()
            || target < MIN_SLA_TARGET_PERCENTAGE
            || target > MAX_SLA_TARGET_PERCENTAGE
        {
            return Some(format!(
                "The SLA target is a percentage from {MIN_SLA_TARGET_PERCENTAGE} to {MAX_SLA_TARGET_PERCENTAGE}."
            ));
        }
    }
    None
}

/// What only OneUptime writes of a product: its monitor and SLO, under both of their names.
const SERVER_SET_COLUMNS: [&str; 4] = [
    "monitorId",
    "monitor",
    "serviceLevelObjectiveId",
    "serviceLevelObjective",
];

/// `formatTimeOfDay`: minutes after midnight as `07:00`.
pub fn format_time_of_day(minute_of_day: i64) -> String {
    let minutes = minute_of_day.rem_euclid(MINUTES_PER_DAY);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// `normalizeTimeOfDay`: a time of day the write sets kept as `HH:MM`, and an empty one as
/// none.
fn normalize_time_of_day(data: &mut PgRow) {
    let Some(Value::String(time)) = data.get("freshByTimeOfDay") else {
        return;
    };
    let normalized = match parse_time_of_day(Some(time)) {
        Some(minute_of_day) => Value::String(format_time_of_day(minute_of_day)),
        None if js_trim(time).is_empty() => Value::Null,
        None => return,
    };
    data.insert("freshByTimeOfDay".to_string(), normalized);
}

fn refuse_sla(
    fresh_by_time_of_day: Option<&Value>,
    max_data_age_in_minutes: Option<&Value>,
    sla_target_percentage: Option<&Value>,
) -> Result<(), DbError> {
    match data_product_sla_error(
        fresh_by_time_of_day,
        max_data_age_in_minutes,
        sla_target_percentage,
    ) {
        Some(error) => Err(DbError::BadData(error)),
        None => Ok(()),
    }
}

/// The products a delete removes, read before they go (`DeletedProducts`).
struct DeletedProducts {
    products: Vec<PgRow>,
}

/// `DataProductService`'s hooks.
#[derive(Debug, Clone, Copy, Default)]
pub struct DataProductHooks;

/// Deletes the row `id` of `table_name` in `project_id`, as OneUptime.
async fn delete_of_project(
    ctx: &HookContext<'_>,
    table_name: &str,
    id: String,
    project_id: Option<String>,
) -> Result<u64, DbError> {
    let query = Map::from_iter([
        ("_id".to_string(), Value::String(id)),
        (
            "projectId".to_string(),
            project_id.map_or(Value::Null, Value::String),
        ),
    ]);
    let mut delete_by = DeleteBy::new(query, root());
    delete_by.limit = 1;
    ctx.service.delete_by(table(table_name)?, delete_by).await
}

#[async_trait]
impl ModelHooks for DataProductHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // The product's monitor and SLO are the products' sync's to make.
        refuse_server_set_columns(&create_by, ctx.table, &SERVER_SET_COLUMNS)?;
        let data = &mut create_by.data;
        refuse_sla(
            data.get("freshByTimeOfDay"),
            data.get("maxDataAgeInMinutes"),
            data.get("slaTargetPercentage"),
        )?;
        normalize_time_of_day(data);
        if matches!(data.get("slaTargetPercentage"), None | Some(Value::Null)) {
            data.insert(
                "slaTargetPercentage".to_string(),
                Value::from(DEFAULT_SLA_TARGET_PERCENTAGE),
            );
        }
        data.insert(
            "badgeToken".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        Ok(OnCreate::new(create_by))
    }

    /// An update that changes the SLA has it checked as it will be saved, for every product it
    /// writes - and never a product its caller may not write.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let changes_sla = SLA_FIELDS
            .iter()
            .any(|field| update_by.data.contains_key(*field));
        if !changes_sla {
            return Ok(OnUpdate::new(update_by));
        }
        let products = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select(&SLA_FIELDS))
            .await?;
        let data = &update_by.data;
        for product in &products {
            let field = |name: &str| data.get(name).or_else(|| product.get(name));
            refuse_sla(
                field("freshByTimeOfDay"),
                field("maxDataAgeInMinutes"),
                field("slaTargetPercentage"),
            )?;
        }
        normalize_time_of_day(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let products = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId", "monitorId", "serviceLevelObjectiveId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedProducts { products }),
        ))
    }

    /// A deleted product's monitor and SLO go with it: nobody's are left over. What could not
    /// be deleted is logged, never a reason the delete fails.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_delete.carry_forward.take::<DeletedProducts>() else {
            return Ok(());
        };
        for product in rows_deleted(&carried.products, deleted_ids) {
            let project_id = id_of(product, "projectId");
            let deleted = async {
                if let Some(slo_id) = id_of(product, "serviceLevelObjectiveId") {
                    delete_of_project(&ctx, "ServiceLevelObjective", slo_id, project_id.clone())
                        .await?;
                }
                if let Some(monitor_id) = id_of(product, "monitorId") {
                    delete_of_project(&ctx, "Monitor", monitor_id, project_id.clone()).await?;
                }
                Ok::<(), DbError>(())
            }
            .await;
            if let Err(error) = deleted {
                tracing::error!(
                    error = %error,
                    "Data Observability: could not delete the monitor and SLO of data product {}",
                    id_of(product, "_id").unwrap_or_default()
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn error(time: Value, age: Value, target: Value) -> Option<String> {
        let read = |value: &Value| (!value.is_null()).then_some(value.clone());
        let (time, age, target) = (read(&time), read(&age), read(&target));
        data_product_sla_error(time.as_ref(), age.as_ref(), target.as_ref())
    }

    #[test]
    fn a_product_promises_fresh_data_by_a_time_or_an_age() {
        let none = Value::Null;
        assert_eq!(error(json!("07:00"), none.clone(), none.clone()), None);
        assert_eq!(error(json!(" 7:05 "), none.clone(), json!(99.9)), None);
        assert_eq!(error(none.clone(), json!(60), json!("95")), None);
        assert_eq!(error(none.clone(), json!("120"), none.clone()), None);
        assert_eq!(
            error(json!("7am"), json!(60), none.clone()).as_deref(),
            Some("Fresh By is a time of day in UTC, written HH:MM, such as 07:00.")
        );
        let age = "Maximum Data Age is a whole number of minutes, from 15 to 10080 (a week).";
        for minutes in [
            json!(10),
            json!(10_081),
            json!(30.5),
            json!("soon"),
            json!(0),
        ] {
            assert_eq!(
                error(none.clone(), minutes.clone(), none.clone()).as_deref(),
                Some(age),
                "{minutes}"
            );
        }
        let missing = "A data product needs a freshness SLA: a time of day its data lands by, a maximum age, or both.";
        assert_eq!(
            error(none.clone(), none.clone(), none.clone()).as_deref(),
            Some(missing)
        );
        assert_eq!(
            error(json!("  "), json!(""), none.clone()).as_deref(),
            Some(missing)
        );
        let target = "The SLA target is a percentage from 50 to 99.999.";
        for percent in [json!(49.9), json!(100), json!("lots")] {
            assert_eq!(
                error(json!("07:00"), none.clone(), percent.clone()).as_deref(),
                Some(target),
                "{percent}"
            );
        }
    }

    #[test]
    fn a_time_of_day_is_kept_as_hours_and_minutes() {
        assert_eq!(format_time_of_day(7 * 60 + 5), "07:05");
        assert_eq!(format_time_of_day(-1), "23:59");
        assert_eq!(format_time_of_day(MINUTES_PER_DAY + 1), "00:01");
        let mut data = Map::from_iter([("freshByTimeOfDay".to_string(), json!(" 7:00 "))]);
        normalize_time_of_day(&mut data);
        assert_eq!(data["freshByTimeOfDay"], json!("07:00"));
        data.insert("freshByTimeOfDay".to_string(), json!("  "));
        normalize_time_of_day(&mut data);
        assert_eq!(data["freshByTimeOfDay"], Value::Null);
        let mut untouched = Map::new();
        normalize_time_of_day(&mut untouched);
        assert!(untouched.is_empty());
    }

    #[test]
    fn a_value_is_a_number_as_javascript_reads_one() {
        assert_eq!(js_number(&json!(" 60 ")), 60.0);
        assert_eq!(js_number(&json!(true)), 1.0);
        assert_eq!(js_number(&json!([45])), 45.0);
        assert!(js_number(&json!({})).is_nan());
        assert!(js_number(&json!("1,5")).is_nan());
    }
}
