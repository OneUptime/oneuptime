//! The hooks of a custom line item (`CloudCostLineItemService`): a charge or credit a
//! cloud's bill does not carry, added to an account or a cost group. One is checked as it
//! is written: an amount above zero (its kind says which way it goes), a currency code, a
//! kind and a repeat OneUptime knows, an end no earlier than the start, and exactly one of
//! an account and a group to add it to.

use crate::budgets::normalize_amount;
use crate::js;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ou_db_pg::relation_id;
use ou_db_pg::{
    unwrap_typed_wire_scalar, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate,
    UpdateBy,
};
use serde_json::{Map, Value};

/// `CLOUD_COST_LINE_ITEM_AMOUNT_ERROR`.
pub const CLOUD_COST_LINE_ITEM_AMOUNT_ERROR: &str =
    "The amount must be a number greater than 0. Choose Credit to take it off the spend.";
/// `CLOUD_COST_LINE_ITEM_CURRENCY_ERROR`.
pub const CLOUD_COST_LINE_ITEM_CURRENCY_ERROR: &str =
    "The currency must be a three-letter code such as USD or EUR.";
/// `CLOUD_COST_LINE_ITEM_KIND_ERROR`.
pub const CLOUD_COST_LINE_ITEM_KIND_ERROR: &str =
    "Choose whether the line item is a Charge or a Credit.";
/// `CLOUD_COST_LINE_ITEM_RECURRENCE_ERROR`.
pub const CLOUD_COST_LINE_ITEM_RECURRENCE_ERROR: &str =
    "Choose whether the line item counts Once or Monthly.";
/// `CLOUD_COST_LINE_ITEM_START_ERROR`.
pub const CLOUD_COST_LINE_ITEM_START_ERROR: &str =
    "Choose the day a line item is for, or the first month it counts in.";
/// `CLOUD_COST_LINE_ITEM_END_ERROR`.
pub const CLOUD_COST_LINE_ITEM_END_ERROR: &str =
    "A line item's end date must be on or after its start date.";
/// `CLOUD_COST_LINE_ITEM_TARGET_ERROR`.
pub const CLOUD_COST_LINE_ITEM_TARGET_ERROR: &str =
    "Add the line item to an account or to a cost group, not both.";

/// A line item's account and group, by their id columns and their relations.
const ACCOUNT_KEYS: [&str; 2] = ["cloudAccountId", "cloudAccount"];
const GROUP_KEYS: [&str; 2] = ["cloudCostGroupId", "cloudCostGroup"];

fn refused(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// `normalizeCurrency`: a three-letter code, in capitals.
pub fn normalize_currency(value: Option<&Value>) -> Result<Value, DbError> {
    let currency = value
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_uppercase())
        .unwrap_or_default();
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(refused(CLOUD_COST_LINE_ITEM_CURRENCY_ERROR));
    }
    Ok(Value::String(currency))
}

/// One of `known`, or `default` for none (`normalizeKind`, `normalizeRecurrence`).
fn normalize_choice(
    value: Option<&Value>,
    known: [&str; 2],
    default: &str,
    error: &str,
) -> Result<Value, DbError> {
    match value {
        None | Some(Value::Null) => Ok(Value::String(default.to_string())),
        Some(Value::String(choice)) if choice.is_empty() => Ok(Value::String(default.to_string())),
        Some(Value::String(choice)) if known.contains(&choice.as_str()) => {
            Ok(Value::String(choice.clone()))
        }
        Some(_) => Err(refused(error)),
    }
}

/// `normalizeKind`: a `Charge` adds to the spend, a `Credit` takes off it.
pub fn normalize_kind(value: Option<&Value>) -> Result<Value, DbError> {
    let kinds = ["Charge", "Credit"];
    normalize_choice(value, kinds, "Charge", CLOUD_COST_LINE_ITEM_KIND_ERROR)
}

/// `normalizeRecurrence`: on one day (`Once`), or every month from its first (`Monthly`).
pub fn normalize_recurrence(value: Option<&Value>) -> Result<Value, DbError> {
    let recurrences = ["Once", "Monthly"];
    normalize_choice(
        value,
        recurrences,
        "Monthly",
        CLOUD_COST_LINE_ITEM_RECURRENCE_ERROR,
    )
}

/// `readDate`: the moment a value names - an ISO 8601 date or time, bare or as the wire
/// writes one - or `None` for none or one that does not read.
pub fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = unwrap_typed_wire_scalar(value?).ok()?;
    let text = js::trim(value.as_str()?);
    if let Ok(moment) = DateTime::parse_from_rfc3339(text) {
        return Some(moment.with_timezone(&Utc));
    }
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(day.and_time(chrono::NaiveTime::MIN).and_utc());
    }
    // A time without a zone is read on the server's clock, which is UTC.
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
        .map(|moment| moment.and_utc())
}

/// `checkDates`: an end no earlier than the start, for an item that has both.
fn check_dates(start: Option<&Value>, end: Option<&Value>) -> Result<(), DbError> {
    match (read_date(start), read_date(end)) {
        (Some(start), Some(end)) if end < start => Err(refused(CLOUD_COST_LINE_ITEM_END_ERROR)),
        _ => Ok(()),
    }
}

/// The hooks of `CloudCostLineItem`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudCostLineItemHooks;

#[async_trait]
impl ModelHooks for CloudCostLineItemHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let amount = normalize_amount(data.get("amount"), CLOUD_COST_LINE_ITEM_AMOUNT_ERROR)?;
        data.insert("amount".to_string(), amount);
        let kind = normalize_kind(data.get("kind"))?;
        data.insert("kind".to_string(), kind);
        let recurrence = normalize_recurrence(data.get("recurrence"))?;
        data.insert("recurrence".to_string(), recurrence);
        if data.contains_key("currency") {
            let currency = normalize_currency(data.get("currency"))?;
            data.insert("currency".to_string(), currency);
        }
        if read_date(data.get("startDate")).is_none() {
            return Err(refused(CLOUD_COST_LINE_ITEM_START_ERROR));
        }
        check_dates(data.get("startDate"), data.get("endDate"))?;
        let account = relation_id::read_into_id_column(data, &ACCOUNT_KEYS, "Cloud Account")?;
        let group = relation_id::read_into_id_column(data, &GROUP_KEYS, "Cost Group")?;
        if account.is_some() == group.is_some() {
            return Err(refused(CLOUD_COST_LINE_ITEM_TARGET_ERROR));
        }
        Ok(OnCreate::new(create_by))
    }

    /// What an edit sends is checked; dates and targets with what the line items hold now,
    /// for what the edit leaves.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if let Some(amount) = data.get("amount").filter(|amount| !amount.is_null()) {
            let amount = normalize_amount(Some(amount), CLOUD_COST_LINE_ITEM_AMOUNT_ERROR)?;
            data.insert("amount".to_string(), amount);
        }
        if data.contains_key("kind") {
            let kind = normalize_kind(data.get("kind"))?;
            data.insert("kind".to_string(), kind);
        }
        if data.contains_key("recurrence") {
            let recurrence = normalize_recurrence(data.get("recurrence"))?;
            data.insert("recurrence".to_string(), recurrence);
        }
        if let Some(currency) = data.get("currency").filter(|currency| !currency.is_null()) {
            let currency = normalize_currency(Some(currency))?;
            data.insert("currency".to_string(), currency);
        }
        if data.contains_key("startDate") && read_date(data.get("startDate")).is_none() {
            return Err(refused(CLOUD_COST_LINE_ITEM_START_ERROR));
        }
        let touches_dates = data.contains_key("startDate") || data.contains_key("endDate");
        let sends_account = relation_id::is_present(data, &ACCOUNT_KEYS);
        let sends_group = relation_id::is_present(data, &GROUP_KEYS);
        // What the write names under either name: the two must agree.
        let sent_account = if sends_account {
            relation_id::read_into_id_column(data, &ACCOUNT_KEYS, "Cloud Account")?
        } else {
            None
        };
        let sent_group = if sends_group {
            relation_id::read_into_id_column(data, &GROUP_KEYS, "Cost Group")?
        } else {
            None
        };
        if !touches_dates && !sends_account && !sends_group {
            return Ok(OnUpdate::new(update_by));
        }
        let select: Map<String, Value> =
            ["startDate", "endDate", "cloudAccountId", "cloudCostGroupId"]
                .into_iter()
                .map(|column| (column.to_string(), Value::Bool(true)))
                .collect();
        let items = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let data = &update_by.data;
        for item in items {
            let written_or_held = |column: &str| match data.get(column) {
                Some(written) => Some(written.clone()),
                None => item.get(column).cloned(),
            };
            check_dates(
                written_or_held("startDate").as_ref(),
                written_or_held("endDate").as_ref(),
            )?;
            let account = if sends_account {
                sent_account.clone()
            } else {
                item.get("cloudAccountId").and_then(relation_id::read)
            };
            let group = if sends_group {
                sent_group.clone()
            } else {
                item.get("cloudCostGroupId").and_then(relation_id::read)
            };
            if account.is_some() == group.is_some() {
                return Err(refused(CLOUD_COST_LINE_ITEM_TARGET_ERROR));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_line_item_s_values_are_ones_oneuptime_knows() -> Result<(), DbError> {
        assert_eq!(normalize_currency(Some(&json!(" eur ")))?, json!("EUR"));
        for refused_currency in [json!("EURO"), json!("E1R"), json!(""), json!(978)] {
            assert_eq!(
                normalize_currency(Some(&refused_currency)),
                Err(refused(CLOUD_COST_LINE_ITEM_CURRENCY_ERROR))
            );
        }
        assert!(normalize_currency(None).is_err());
        assert_eq!(normalize_kind(None)?, json!("Charge"));
        assert_eq!(normalize_kind(Some(&json!("")))?, json!("Charge"));
        assert_eq!(normalize_kind(Some(&json!(null)))?, json!("Charge"));
        assert_eq!(normalize_kind(Some(&json!("Credit")))?, json!("Credit"));
        assert_eq!(
            normalize_kind(Some(&json!("credit"))),
            Err(refused(CLOUD_COST_LINE_ITEM_KIND_ERROR))
        );
        assert_eq!(normalize_recurrence(None)?, json!("Monthly"));
        assert_eq!(normalize_recurrence(Some(&json!("Once")))?, json!("Once"));
        assert_eq!(
            normalize_recurrence(Some(&json!(1))),
            Err(refused(CLOUD_COST_LINE_ITEM_RECURRENCE_ERROR))
        );
        Ok(())
    }

    #[test]
    fn dates_read_in_the_forms_a_write_sends() {
        let day = |text: &str| read_date(Some(&json!(text))).map(|at| at.to_rfc3339());
        assert_eq!(
            day("2026-03-01"),
            Some("2026-03-01T00:00:00+00:00".to_string())
        );
        assert_eq!(
            day("2026-03-01T10:30:00+02:00"),
            Some("2026-03-01T08:30:00+00:00".to_string())
        );
        assert_eq!(
            day("2026-03-01T10:30:00.5"),
            Some("2026-03-01T10:30:00.500+00:00".to_string())
        );
        assert_eq!(
            day("2026-03-01T10:30"),
            Some("2026-03-01T10:30:00+00:00".to_string())
        );
        assert_eq!(day("next week"), None);
        assert_eq!(day(""), None);
        let wire = json!({"_type": "DateTime", "value": "2026-03-01T00:00:00Z"});
        assert!(read_date(Some(&wire)).is_some());
        assert_eq!(read_date(Some(&json!(1_700_000_000_000_u64))), None);
        assert_eq!(read_date(Some(&json!(null))), None);
        assert_eq!(read_date(None), None);
        assert_eq!(
            check_dates(Some(&json!("2026-03-02")), Some(&json!("2026-03-01"))),
            Err(refused(CLOUD_COST_LINE_ITEM_END_ERROR))
        );
        assert_eq!(
            check_dates(Some(&json!("2026-03-01")), Some(&json!("2026-03-01"))),
            Ok(())
        );
        assert_eq!(check_dates(Some(&json!("2026-03-02")), None), Ok(()));
    }
}
