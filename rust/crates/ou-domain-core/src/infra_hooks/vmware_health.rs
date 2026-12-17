//! A project's VMware health rules (`VMwareHealthSetting`, #11157), as Node's
//! `VMwareHealthSettingService` guards what is written: each threshold is a whole number - a
//! percent from 0 to 100, a rate or an amount from 0 - or nothing, which turns its rule off;
//! each wait ("for at least N minutes", #11469) is a whole number of minutes from 0 to 30, and
//! never off. The rules are `Common/Types/VMware/VMwareHealthRules`.

use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use ou_model_hooks::js;
use serde_json::Value;

/// `VMWARE_HEALTH_MAX_EVALUATION_MINUTES`: the longest a group's rules can wait.
pub const VMWARE_HEALTH_MAX_EVALUATION_MINUTES: f64 = 30.0;

/// `VMWARE_HEALTH_PERCENT_ERROR`.
pub const VMWARE_HEALTH_PERCENT_ERROR: &str =
    "A percent threshold is a whole number from 0 to 100, or empty to turn its rule off.";
/// `VMWARE_HEALTH_AMOUNT_ERROR`.
pub const VMWARE_HEALTH_AMOUNT_ERROR: &str =
    "A threshold is a whole number from 0, or empty to turn its rule off.";
/// `VMWARE_HEALTH_PERIOD_ERROR`.
pub const VMWARE_HEALTH_PERIOD_ERROR: &str =
    "A wait is a whole number of minutes from 0 to 30. 0 judges the latest report.";

/// What a rule is: a share from 0 to 100, an amount or rate from 0, or a wait in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RuleKind {
    Percent,
    Amount,
    Period,
}

/// `VMWARE_HEALTH_RULE_KEYS`, each with its kind (`VMWARE_HEALTH_PERCENT_RULE_KEYS`,
/// `VMWARE_HEALTH_PERIOD_RULE_KEYS`).
pub(super) const VMWARE_HEALTH_RULES: &[(&str, RuleKind)] = &[
    ("hostCpuWarningPercent", RuleKind::Percent),
    ("hostMemoryWarningPercent", RuleKind::Percent),
    ("datastoreWarningPercent", RuleKind::Percent),
    ("datastoreCriticalPercent", RuleKind::Percent),
    ("vmSwapOutCriticalKibPerSecond", RuleKind::Amount),
    ("vmSwapInWarningKibPerSecond", RuleKind::Amount),
    ("vmSwappedWarningMebibytes", RuleKind::Amount),
    ("vmBalloonedWarningMebibytes", RuleKind::Amount),
    ("vmCpuReadyWarningPercent", RuleKind::Percent),
    ("resourcePoolSwapOutWarningKibPerSecond", RuleKind::Amount),
    ("hostEvaluationMinutes", RuleKind::Period),
    ("datastoreEvaluationMinutes", RuleKind::Period),
    ("vmSwapEvaluationMinutes", RuleKind::Period),
    ("vmMemoryCpuEvaluationMinutes", RuleKind::Period),
    ("resourcePoolEvaluationMinutes", RuleKind::Period),
];

/// `Number.isInteger(value)`.
fn is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

/// `VMwareHealthSettingService.checkValues`: refuses, in words the person can act on, any value
/// no threshold can be. Nothing sent and nothing set (`null` or `""`) pass: the one keeps the
/// column as it is, the other turns the rule off.
pub fn check_values(data: &PgRow) -> Result<(), DbError> {
    for (key, kind) in VMWARE_HEALTH_RULES {
        let value = match data.get(*key) {
            None | Some(Value::Null) => continue,
            Some(Value::String(text)) if text.is_empty() => continue,
            Some(value) => value,
        };
        let threshold = js::to_number(value);
        let refusal = match kind {
            RuleKind::Period => (!is_integer(threshold)
                || threshold < 0.0
                || threshold > VMWARE_HEALTH_MAX_EVALUATION_MINUTES)
                .then_some(VMWARE_HEALTH_PERIOD_ERROR),
            RuleKind::Percent => (!is_integer(threshold) || threshold < 0.0 || threshold > 100.0)
                .then_some(VMWARE_HEALTH_PERCENT_ERROR),
            RuleKind::Amount => {
                (!is_integer(threshold) || threshold < 0.0).then_some(VMWARE_HEALTH_AMOUNT_ERROR)
            }
        };
        if let Some(refusal) = refusal {
            return Err(DbError::BadData(refusal.to_string()));
        }
    }
    Ok(())
}

/// `nullEmptyThresholds`: an empty field arrives as `""`, a threshold turned off; a wait is
/// never off, so an empty one, or one set to nothing, is 0 - the latest report.
pub fn null_empty_thresholds(data: &mut PgRow) {
    for (key, kind) in VMWARE_HEALTH_RULES {
        let Some(value) = data.get_mut(*key) else {
            continue;
        };
        let empty = value.as_str() == Some("");
        if *kind == RuleKind::Period {
            if empty || value.is_null() {
                *value = Value::from(0);
            }
        } else if empty {
            *value = Value::Null;
        }
    }
}

/// The hooks of `VMwareHealthSetting`, the one row per project VMware > Settings > Health Rules
/// makes with every default the first time it is opened.
#[derive(Debug, Default)]
pub struct VMwareHealthSettingHooks;

#[async_trait]
impl ModelHooks for VMwareHealthSettingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_values(&create_by.data)?;
        null_empty_thresholds(&mut create_by.data);
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_values(&update_by.data)?;
        null_empty_thresholds(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refused(value: Value) -> Option<String> {
        match check_values(&row(value)) {
            Err(DbError::BadData(message)) => Some(message),
            _ => None,
        }
    }

    #[test]
    fn thresholds_and_waits_are_checked_and_normalised_as_node_did() {
        assert_eq!(
            refused(json!({ "hostCpuWarningPercent": 101 })).as_deref(),
            Some(VMWARE_HEALTH_PERCENT_ERROR)
        );
        assert_eq!(
            refused(json!({ "hostCpuWarningPercent": 12.5 })).as_deref(),
            Some(VMWARE_HEALTH_PERCENT_ERROR)
        );
        assert_eq!(
            refused(json!({ "vmSwappedWarningMebibytes": -1 })).as_deref(),
            Some(VMWARE_HEALTH_AMOUNT_ERROR)
        );
        assert_eq!(
            refused(json!({ "hostEvaluationMinutes": 31 })).as_deref(),
            Some(VMWARE_HEALTH_PERIOD_ERROR)
        );
        assert_eq!(
            refused(json!({ "vmSwappedWarningMebibytes": "abc" })).as_deref(),
            Some(VMWARE_HEALTH_AMOUNT_ERROR)
        );
        assert_eq!(
            refused(
                json!({ "hostCpuWarningPercent": "80", "vmSwappedWarningMebibytes": 5000, "hostEvaluationMinutes": 30 })
            ),
            None
        );
        assert_eq!(
            refused(json!({ "hostCpuWarningPercent": "", "hostEvaluationMinutes": null })),
            None
        );

        let mut data = row(
            json!({ "hostCpuWarningPercent": "", "hostEvaluationMinutes": "", "datastoreEvaluationMinutes": null, "vmSwappedWarningMebibytes": 7 }),
        );
        null_empty_thresholds(&mut data);
        assert_eq!(
            Value::Object(data),
            json!({ "hostCpuWarningPercent": null, "hostEvaluationMinutes": 0, "datastoreEvaluationMinutes": 0, "vmSwappedWarningMebibytes": 7 })
        );
    }
}
