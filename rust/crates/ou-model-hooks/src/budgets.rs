//! A budget's amount and the shares of it an alert is raised at (`Types/Cloud/CloudCost`),
//! and the hooks of an OpenStack project's budget (`OpenStackBudgetService`).

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, UpdateBy};
use serde_json::Value;

/// The shares of a budget an alert is raised at when it names none.
pub const CLOUD_BUDGET_DEFAULT_THRESHOLDS: [i64; 2] = [80, 100];
/// The lowest share of a budget an alert may be raised at, in percent.
pub const CLOUD_BUDGET_THRESHOLD_MIN: f64 = 1.0;
/// The highest share of a budget an alert may be raised at, in percent.
pub const CLOUD_BUDGET_THRESHOLD_MAX: f64 = 1000.0;

/// `OPENSTACK_BUDGET_AMOUNT_ERROR`.
pub const OPENSTACK_BUDGET_AMOUNT_ERROR: &str =
    "The monthly amount must be a number greater than 0.";

/// What a person may write between the shares, in any language.
fn is_threshold_separator(c: char) -> bool {
    matches!(
        c,
        ',' | '\u{60c}' | '\u{3001}' | '\u{ff0c}' | ';' | '\u{61b}' | ' ' | '\t' | '\n' | '\r'
    )
}

fn is_percent_sign(c: char) -> bool {
    matches!(c, '%' | '\u{66a}' | '\u{ff05}')
}

/// A digit as Latin: Persian, Arabic-Indic and full-width digits are read too.
fn to_latin_digit(c: char) -> char {
    let code = u32::from(c);
    [0x06f0, 0x0660, 0xff10]
        .into_iter()
        .find(|zero| (*zero..=*zero + 9).contains(&code))
        .and_then(|zero| char::from_digit(code - zero, 10))
        .unwrap_or(c)
}

/// `splitCloudBudgetThresholds`: the shares written in a budget's Alert At, one per entry:
/// "50%, 90 ,100" is `["50", "90", "100"]`.
pub fn split_cloud_budget_thresholds(text: &str) -> Vec<String> {
    let mut entries = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if is_threshold_separator(c) {
            if !current.is_empty() {
                entries.push(std::mem::take(&mut current));
            }
            continue;
        }
        if !is_percent_sign(c) {
            current.push(to_latin_digit(c));
        }
    }
    if !current.is_empty() {
        entries.push(current);
    }
    entries
}

/// A share as written, as a whole percent, or `None` when it is not one.
fn read_threshold(entry: &Value) -> Option<i64> {
    let text = match entry {
        Value::Number(_) => js::to_string(entry),
        Value::String(text) => js::trim(text).to_string(),
        _ => return None,
    };
    let value = js::round(js::string_to_number(&text));
    let in_range = (CLOUD_BUDGET_THRESHOLD_MIN..=CLOUD_BUDGET_THRESHOLD_MAX).contains(&value);
    // Exact: a whole number from 1 to 1000.
    (!text.is_empty() && in_range).then_some(value as i64)
}

/// `readCloudBudgetThresholds`: a budget's thresholds as kept, whole percents from 1 to
/// 1000, each once, lowest first; the defaults when none reads.
pub fn read_cloud_budget_thresholds(value: &Value) -> Vec<i64> {
    let raw: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        Value::String(text) => split_cloud_budget_thresholds(text)
            .into_iter()
            .map(Value::String)
            .collect(),
        _ => Vec::new(),
    };
    let mut thresholds: Vec<i64> = Vec::new();
    for threshold in raw.iter().filter_map(read_threshold) {
        if !thresholds.contains(&threshold) {
            thresholds.push(threshold);
        }
    }
    thresholds.sort_unstable();
    if thresholds.is_empty() {
        CLOUD_BUDGET_DEFAULT_THRESHOLDS.to_vec()
    } else {
        thresholds
    }
}

/// A budget's thresholds as its column keeps them: "80,100".
pub fn normalize_thresholds(value: &Value) -> Value {
    let thresholds: Vec<String> = read_cloud_budget_thresholds(value)
        .iter()
        .map(ToString::to_string)
        .collect();
    Value::String(thresholds.join(","))
}

/// An amount as a number above zero, refused with `error` otherwise; a form's number field
/// sends text.
pub fn normalize_amount(value: Option<&Value>, error: &str) -> Result<Value, DbError> {
    let amount = match value {
        Some(Value::String(text)) if js::trim(text).is_empty() => f64::NAN,
        Some(Value::String(text)) => js::string_to_number(text),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if !amount.is_finite() || amount <= 0.0 {
        return Err(DbError::BadData(error.to_string()));
    }
    Ok(js::number_value(amount))
}

/// The hooks of `OpenStackBudget`: an amount above zero, and the thresholds as whole
/// percents.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenStackBudgetHooks;

#[async_trait]
impl ModelHooks for OpenStackBudgetHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let amount = normalize_amount(data.get("monthlyAmount"), OPENSTACK_BUDGET_AMOUNT_ERROR)?;
        data.insert("monthlyAmount".to_string(), amount);
        if let Some(thresholds) = data.get("alertThresholds") {
            let thresholds = normalize_thresholds(thresholds);
            data.insert("alertThresholds".to_string(), thresholds);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Each only when the request sent it: an edit of the name leaves the rest.
        let data = &mut update_by.data;
        if let Some(amount) = data.get("monthlyAmount").filter(|v| !v.is_null()) {
            let amount = normalize_amount(Some(amount), OPENSTACK_BUDGET_AMOUNT_ERROR)?;
            data.insert("monthlyAmount".to_string(), amount);
        }
        if let Some(thresholds) = data.get("alertThresholds").filter(|v| !v.is_null()) {
            let thresholds = normalize_thresholds(thresholds);
            data.insert("alertThresholds".to_string(), thresholds);
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn thresholds_read_as_a_person_writes_them() {
        assert_eq!(
            split_cloud_budget_thresholds("50%, 90 ,100"),
            vec!["50", "90", "100"]
        );
        assert_eq!(
            split_cloud_budget_thresholds("\u{6f5}\u{6f0}\u{66a}\u{60c} \u{6f9}\u{6f0}\u{66a}"),
            vec!["50", "90"]
        );
        assert_eq!(
            read_cloud_budget_thresholds(&json!("100, 50, 50, 0, 1001, x")),
            vec![50, 100]
        );
        assert_eq!(
            read_cloud_budget_thresholds(&json!([90, "75.5", true, null])),
            vec![76, 90]
        );
        assert_eq!(split_cloud_budget_thresholds("50, "), vec!["50"]);
        assert_eq!(read_cloud_budget_thresholds(&json!("abc")), vec![80, 100]);
        assert_eq!(read_cloud_budget_thresholds(&json!(null)), vec![80, 100]);
        assert_eq!(normalize_thresholds(&json!("110,20")), json!("20,110"));
    }

    #[test]
    fn an_amount_is_a_number_above_zero() {
        assert_eq!(normalize_amount(Some(&json!(" 250 ")), "e"), Ok(json!(250)));
        assert_eq!(normalize_amount(Some(&json!(12.5)), "e"), Ok(json!(12.5)));
        for refused in [
            json!(""),
            json!("0"),
            json!(-3),
            json!("ten"),
            json!(true),
            json!(null),
        ] {
            assert_eq!(
                normalize_amount(Some(&refused), "e"),
                Err(DbError::BadData("e".to_string())),
                "{refused}"
            );
        }
        assert!(normalize_amount(None, "e").is_err());
    }
}
