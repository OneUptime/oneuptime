//! The hooks of a project's AI spend: an LLM cost budget (`LlmCostBudgetService`) and an LLM
//! model price (`LlmModelPriceService`).
//!
//! A budget fires no alert itself: the evaluation job publishes each budget's spend as metrics,
//! and Metrics monitors alert on them. These hooks guard what is written: numbers reach the
//! server as text from the Dashboard's number fields, and are checked and kept as numbers.

use crate::feed::columns;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};

/// A budget of nothing, or of no number.
pub const BUDGET_PROBLEM: &str = "Daily budget must be a number greater than 0.";
/// A budget that counts neither of the two spends.
pub const SPEND_SOURCE_PROBLEM: &str = "Count spend from must be 'calls' (your AI calls) or 'providers' (your connected AI provider accounts).";
/// A price for no model.
pub const MODEL_PREFIX_PROBLEM: &str = "Model prefix is required and cannot be empty.";

/// What a budget counts (`LlmBudgetSpendSource`): the project's AI calls, or what its connected
/// AI provider accounts report.
const SPEND_SOURCES: [&str; 2] = ["calls", PROVIDERS];
const PROVIDERS: &str = "providers";

/// The optional service a budget is for, id column first.
const SERVICE_KEYS: [&str; 2] = ["serviceId", "service"];

/// A number a request sent as one, or as text; `None` for anything else.
fn sent_number(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// The hooks of `LlmCostBudget`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmCostBudgetHooks;

/// A daily budget as it is kept (`validateDailyBudget`).
fn read_daily_budget(value: Option<&Value>) -> Result<Value, DbError> {
    sent_number(value)
        .filter(|budget| *budget > 0.0)
        .map(js::number_value)
        .ok_or_else(|| DbError::BadData(BUDGET_PROBLEM.to_string()))
}

/// Checks what a budget counts, and takes the service out of one that counts provider accounts:
/// their bills name no service, and a form that switches to them may still send the old one.
fn check_spend_source(data: &mut PgRow) -> Result<(), DbError> {
    let source = match data.get("spendSource") {
        None | Some(Value::Null) => return Ok(()),
        Some(source) => source.as_str(),
    };
    if !source.is_some_and(|source| SPEND_SOURCES.contains(&source)) {
        return Err(DbError::BadData(SPEND_SOURCE_PROBLEM.to_string()));
    }
    if source == Some(PROVIDERS) {
        relation_id::stamp(data, &SERVICE_KEYS, None);
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for LlmCostBudgetHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let budget = read_daily_budget(create_by.data.get("dailyBudgetInUSD"))?;
        create_by
            .data
            .insert("dailyBudgetInUSD".to_string(), budget);
        check_spend_source(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let sent = update_by.data.get("dailyBudgetInUSD");
        if sent.is_some_and(|budget| !budget.is_null()) {
            let budget = read_daily_budget(sent)?;
            update_by
                .data
                .insert("dailyBudgetInUSD".to_string(), budget);
        }
        check_spend_source(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

/// The hooks of `LlmModelPrice`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmModelPriceHooks;

/// The two prices of a model, with what a refusal calls them. 0 is a price: free input or
/// output tokens.
const PRICES: [(&str, &str); 2] = [
    ("inputPricePerMillionTokensInUSD", "Input price"),
    ("outputPricePerMillionTokensInUSD", "Output price"),
];

/// A price as it is kept (`validatePrice`).
fn read_price(value: Option<&Value>, label: &str) -> Result<Value, DbError> {
    sent_number(value)
        .filter(|price| *price >= 0.0)
        .map(js::number_value)
        .ok_or_else(|| {
            DbError::BadData(format!(
                "{label} must be a number greater than or equal to 0."
            ))
        })
}

/// A model prefix as it is kept (`validateModelPrefix`): the ingest matches prefixes in lower
/// case, so one kept as "GPT-4o" would match nothing.
fn read_model_prefix(value: Option<&Value>) -> Result<String, DbError> {
    value
        .and_then(Value::as_str)
        .map(|prefix| js::trim(prefix).to_lowercase())
        .filter(|prefix| !prefix.is_empty())
        .ok_or_else(|| DbError::BadData(MODEL_PREFIX_PROBLEM.to_string()))
}

/// Refuses a prefix another price of the project has (`throwIfDuplicatePrefix`): the price of a
/// call would depend on which of the two is read first.
async fn refuse_taken_prefix(
    ctx: &HookContext<'_>,
    project_id: &str,
    prefix: &str,
    own_id: Option<&str>,
) -> Result<(), DbError> {
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("modelPrefix".to_string(), json!(prefix)),
    ]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&columns(&["_id"])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let taken_by = found
        .rows
        .first()
        .and_then(|row| row.get("_id"))
        .and_then(relation_id::read);
    match taken_by {
        Some(id) if !own_id.is_some_and(|own| own.eq_ignore_ascii_case(&id)) => {
            Err(DbError::BadData(format!(
                "A price for the model prefix \"{prefix}\" already exists in this project."
            )))
        }
        _ => Ok(()),
    }
}

#[async_trait]
impl ModelHooks for LlmModelPriceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let prefix = read_model_prefix(data.get("modelPrefix"))?;
        data.insert("modelPrefix".to_string(), json!(prefix));
        for (column, label) in PRICES {
            let price = read_price(data.get(column), label)?;
            data.insert(column.to_string(), price);
        }
        if let Some(project_id) = data.get("projectId").and_then(relation_id::read) {
            refuse_taken_prefix(&ctx, &project_id, &prefix, None).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let is_sent =
            |data: &PgRow, column: &str| data.get(column).is_some_and(|value| !value.is_null());
        let mut renamed_to = None;
        if is_sent(&update_by.data, "modelPrefix") {
            let prefix = read_model_prefix(update_by.data.get("modelPrefix"))?;
            update_by
                .data
                .insert("modelPrefix".to_string(), json!(prefix));
            renamed_to = Some(prefix);
        }
        for (column, label) in PRICES {
            if is_sent(&update_by.data, column) {
                let price = read_price(update_by.data.get(column), label)?;
                update_by.data.insert(column.to_string(), price);
            }
        }
        // A rename must not take another price's prefix.
        if let Some(prefix) = renamed_to {
            let prices = ctx
                .service
                .find_rows_and_hold_update_to_them(
                    ctx.table,
                    &mut update_by,
                    &columns(&["_id", "projectId"]),
                )
                .await?;
            for price in prices {
                if let Some(project_id) = price.get("projectId").and_then(relation_id::read) {
                    let own_id = price.get("_id").and_then(relation_id::read);
                    refuse_taken_prefix(&ctx, &project_id, &prefix, own_id.as_deref()).await?;
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_is_a_number_above_zero_however_it_is_sent() {
        for (sent, kept) in [
            (json!(100), json!(100)),
            (json!("100"), json!(100)),
            (json!(" 2.5 "), json!(2.5)),
        ] {
            assert_eq!(read_daily_budget(Some(&sent)), Ok(kept));
        }
        for refused in [
            json!(0),
            json!(-1),
            json!(""),
            json!("ten"),
            json!(null),
            json!(true),
        ] {
            assert_eq!(
                read_daily_budget(Some(&refused)),
                Err(DbError::BadData(BUDGET_PROBLEM.to_string())),
                "{refused}"
            );
        }
        assert!(read_daily_budget(None).is_err());
    }

    #[test]
    fn a_budget_that_counts_provider_accounts_has_no_service() -> Result<(), DbError> {
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        let mut providers = row(json!({ "spendSource": "providers", "service": { "_id": "s" } }));
        check_spend_source(&mut providers)?;
        assert_eq!(
            Value::Object(providers),
            json!({ "spendSource": "providers", "serviceId": null })
        );
        for kept in [
            json!({ "spendSource": "calls", "serviceId": "s" }),
            json!({ "serviceId": "s" }),
            json!({ "spendSource": null, "serviceId": "s" }),
        ] {
            let mut data = row(kept.clone());
            check_spend_source(&mut data)?;
            assert_eq!(Value::Object(data), kept);
        }
        for refused in [json!("bills"), json!(1)] {
            assert_eq!(
                check_spend_source(&mut row(json!({ "spendSource": refused }))),
                Err(DbError::BadData(SPEND_SOURCE_PROBLEM.to_string()))
            );
        }
        Ok(())
    }

    #[test]
    fn a_price_may_be_zero_and_a_prefix_is_kept_in_lower_case() {
        assert_eq!(read_price(Some(&json!("0")), "Input price"), Ok(json!(0)));
        for refused in [json!(-0.1), json!(" "), json!("free"), json!(null)] {
            assert_eq!(
                read_price(Some(&refused), "Input price"),
                Err(DbError::BadData(
                    "Input price must be a number greater than or equal to 0.".to_string()
                )),
                "{refused}"
            );
        }
        assert_eq!(
            read_model_prefix(Some(&json!(" GPT-4o "))),
            Ok("gpt-4o".to_string())
        );
        for refused in [json!("  "), json!(4), json!(null)] {
            assert_eq!(
                read_model_prefix(Some(&refused)),
                Err(DbError::BadData(MODEL_PREFIX_PROBLEM.to_string()))
            );
        }
    }
}
