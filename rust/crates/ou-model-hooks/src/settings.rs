//! The hooks of a project's cloud cost settings (`CloudCostSettingService`): a cost basis
//! that is one, the days before a commitment ends as whole days (kept the furthest first,
//! "90, 30, 7"), and thresholds as percents (`Types/Cloud/CloudCommitmentAlerts`).

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use serde_json::Value;

/// `CLOUD_COST_BASIS_ERROR`.
pub const CLOUD_COST_BASIS_ERROR: &str = "The cost basis must be billed, amortized or net.";
/// `CLOUD_COMMITMENT_EXPIRY_DAYS_ERROR`.
pub const CLOUD_COMMITMENT_EXPIRY_DAYS_ERROR: &str =
    "Write the days before a commitment ends as whole days, separated by commas, such as 90, 30, 7.";
/// `CLOUD_COMMITMENT_THRESHOLD_ERROR`.
pub const CLOUD_COMMITMENT_THRESHOLD_ERROR: &str = "A threshold is a percent from 1 to 100.";

/// `CloudCostBasis`: what a cost is read as.
pub const CLOUD_COST_BASES: [&str; 3] = ["billed", "amortized", "net"];
/// The days a project alerts at before a commitment ends when it names none.
pub const CLOUD_COMMITMENT_DEFAULT_EXPIRY_DAYS: [u64; 3] = [90, 30, 7];
/// The most days before an end an alert may be set at: a three-year term.
pub const CLOUD_COMMITMENT_EXPIRY_DAYS_MAX: u64 = 1095;

/// What may separate the days: white space, commas and semicolons, in any language.
fn is_days_separator(c: char) -> bool {
    js::is_space(c)
        || matches!(
            c,
            ',' | ';' | '\u{60c}' | '\u{3001}' | '\u{ff0c}' | '\u{61b}'
        )
}

fn split_expiry_days(text: &str) -> Vec<&str> {
    text.split(is_days_separator)
        .map(js::trim)
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// A whole day from 1 to `CLOUD_COMMITMENT_EXPIRY_DAYS_MAX`, or `None`.
fn read_expiry_day(entry: &str) -> Option<u64> {
    let text = js::trim(entry);
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Digits past a u64 are far more days than a term has.
    let days = text.parse::<u64>().ok()?;
    (1..=CLOUD_COMMITMENT_EXPIRY_DAYS_MAX)
        .contains(&days)
        .then_some(days)
}

/// `readCloudCommitmentExpiryDays` of text: the days written, each once, the furthest
/// first; the defaults when none reads.
pub fn read_cloud_commitment_expiry_days(text: &str) -> Vec<u64> {
    let mut days: Vec<u64> = Vec::new();
    for day in split_expiry_days(text)
        .into_iter()
        .filter_map(read_expiry_day)
    {
        if !days.contains(&day) {
            days.push(day);
        }
    }
    days.sort_unstable_by(|a, b| b.cmp(a));
    if days.is_empty() {
        CLOUD_COMMITMENT_DEFAULT_EXPIRY_DAYS.to_vec()
    } else {
        days
    }
}

/// `isCloudCommitmentExpiryDaysText`: whether what was typed is a list of days.
pub fn is_cloud_commitment_expiry_days_text(text: &str) -> bool {
    let entries = split_expiry_days(text);
    !entries.is_empty() && entries.iter().all(|entry| read_expiry_day(entry).is_some())
}

/// A percent from 1 to 100; empty only where the setting may be off.
fn check_percent(value: Option<&Value>, may_be_empty: bool) -> Result<(), DbError> {
    let refused = || {
        Err(DbError::BadData(
            CLOUD_COMMITMENT_THRESHOLD_ERROR.to_string(),
        ))
    };
    match value {
        None => Ok(()),
        Some(Value::Null) => {
            if may_be_empty {
                Ok(())
            } else {
                refused()
            }
        }
        Some(Value::String(text)) if text.is_empty() => {
            if may_be_empty {
                Ok(())
            } else {
                refused()
            }
        }
        Some(value) => {
            let percent = js::to_number(value);
            if percent.is_finite() && (1.0..=100.0).contains(&percent) {
                Ok(())
            } else {
                refused()
            }
        }
    }
}

/// `checkValues`: refuses, in words the person can act on, anything that is not a setting's
/// value, and returns the days before an end as they are kept, when the write sends them.
pub fn check_values(data: &PgRow) -> Result<Option<String>, DbError> {
    if let Some(basis) = data.get("costBasis").filter(|basis| !basis.is_null()) {
        if !basis
            .as_str()
            .is_some_and(|basis| CLOUD_COST_BASES.contains(&basis))
        {
            return Err(DbError::BadData(CLOUD_COST_BASIS_ERROR.to_string()));
        }
    }
    check_percent(data.get("commitmentUtilizationThreshold"), false)?;
    check_percent(data.get("commitmentCoverageThreshold"), true)?;
    let Some(days) = data
        .get("commitmentExpiryAlertDays")
        .filter(|d| !d.is_null())
    else {
        return Ok(None);
    };
    match days.as_str() {
        Some(text) if is_cloud_commitment_expiry_days_text(text) => {
            let days: Vec<String> = read_cloud_commitment_expiry_days(text)
                .iter()
                .map(ToString::to_string)
                .collect();
            Ok(Some(days.join(", ")))
        }
        _ => Err(DbError::BadData(
            CLOUD_COMMITMENT_EXPIRY_DAYS_ERROR.to_string(),
        )),
    }
}

/// The hooks of `CloudCostSetting`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudCostSettingHooks;

#[async_trait]
impl ModelHooks for CloudCostSettingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(days) = check_values(&create_by.data)? {
            create_by
                .data
                .insert("commitmentExpiryAlertDays".to_string(), Value::String(days));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(days) = check_values(&update_by.data)? {
            update_by
                .data
                .insert("commitmentExpiryAlertDays".to_string(), Value::String(days));
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn values(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn days_before_an_end_are_whole_days_kept_the_furthest_first() {
        assert!(is_cloud_commitment_expiry_days_text("90, 30,7"));
        assert!(is_cloud_commitment_expiry_days_text(
            "7\u{3001}30\u{61b} 007"
        ));
        for not_days in [
            "",
            " , ",
            "0",
            "1096",
            "7.5",
            "-7",
            "seven",
            "99999999999999999999999",
        ] {
            assert!(
                !is_cloud_commitment_expiry_days_text(not_days),
                "{not_days}"
            );
        }
        assert_eq!(
            read_cloud_commitment_expiry_days("7, 90 30;30"),
            vec![90, 30, 7]
        );
        assert_eq!(read_cloud_commitment_expiry_days("1095 1"), vec![1095, 1]);
        assert_eq!(read_cloud_commitment_expiry_days("x"), vec![90, 30, 7]);
    }

    #[test]
    fn a_setting_s_values_are_checked() {
        let refused = |data: Value, error: &str| {
            assert_eq!(
                check_values(&values(data.clone())),
                Err(DbError::BadData(error.to_string())),
                "{data}"
            );
        };
        refused(json!({"costBasis": "list"}), CLOUD_COST_BASIS_ERROR);
        refused(json!({"costBasis": 1}), CLOUD_COST_BASIS_ERROR);
        for threshold in [
            json!(null),
            json!(""),
            json!(0),
            json!("101"),
            json!("x"),
            json!({}),
        ] {
            refused(
                json!({"commitmentUtilizationThreshold": threshold}),
                CLOUD_COMMITMENT_THRESHOLD_ERROR,
            );
        }
        refused(
            json!({"commitmentCoverageThreshold": 0.5}),
            CLOUD_COMMITMENT_THRESHOLD_ERROR,
        );
        refused(
            json!({"commitmentExpiryAlertDays": "soon"}),
            CLOUD_COMMITMENT_EXPIRY_DAYS_ERROR,
        );
        refused(
            json!({"commitmentExpiryAlertDays": 30}),
            CLOUD_COMMITMENT_EXPIRY_DAYS_ERROR,
        );

        let fits = json!({
            "costBasis": "net",
            "commitmentUtilizationThreshold": "75",
            "commitmentCoverageThreshold": null,
            "commitmentExpiryAlertDays": "7,90"
        });
        assert_eq!(check_values(&values(fits)), Ok(Some("90, 7".to_string())));
        let off = json!({"costBasis": null, "commitmentCoverageThreshold": "", "commitmentUtilizationThreshold": true});
        assert_eq!(check_values(&values(off)), Ok(None));
        assert_eq!(
            check_values(&values(json!({"commitmentExpiryAlertDays": null}))),
            Ok(None)
        );
    }
}
