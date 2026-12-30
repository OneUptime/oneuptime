//! Settings that can never work, refused as they are saved, in the words Node's services used.
//!
//! An answer nobody offered, a count no rule reaches, a switch without what it needs: such a
//! record saves as well as any other, never does its work, and nothing says so. Whoever writes
//! it is told here: the Dashboard's form, an API client, Terraform or a workflow.

mod data_reconciliation;
mod monitor_templates;
mod paging;
mod periods;
mod recurrences;
mod rules;
mod scrub_rules;
mod secret_keys;
mod service_hours;
mod slo_records;

use crate::feed::columns;
use crate::js;
use crate::line_items::read_date;
use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::Value;
use std::ops::RangeInclusive;
use std::sync::Arc;

/// Looks at what a write holds, and puts a value into the form it is stored in.
type Check = fn(&mut PgRow) -> Result<(), DbError>;

/// What is checked of the records of one table.
#[derive(Clone, Copy)]
pub(crate) struct SettingsChecks {
    table: &'static str,
    on_create: Check,
    on_update: Check,
    together: &'static [Together],
}

impl SettingsChecks {
    /// A check of the values themselves, the same for a new record and a changed one.
    const fn of(table: &'static str, check: Check) -> Self {
        Self {
            table,
            on_create: check,
            on_update: check,
            together: &[],
        }
    }

    const fn and_together(mut self, together: &'static [Together]) -> Self {
        self.together = together;
        self
    }

    fn check_create(&self, data: &mut PgRow) -> Result<(), DbError> {
        (self.on_create)(data)?;
        self.together
            .iter()
            .try_for_each(|together| together.check_create(data))
    }
}

/// Settings that only work together, such as a switch and the number it needs
/// (`ColumnRuleCheck`).
struct Together {
    columns: &'static [&'static str],
    /// Why a record with these values can never work, if it cannot.
    refusal: fn(&PgRow) -> Option<String>,
    /// Whether a record that was saved so before still saves with the values it has, so that
    /// Terraform and a form, which send every field, can change the others.
    keeps_stored: bool,
}

impl Together {
    fn check_create(&self, written: &PgRow) -> Result<(), DbError> {
        (self.refusal)(written).map_or(Ok(()), |refusal| Err(bad(refusal)))
    }

    /// Looks at every record `update_by` writes as the update leaves it.
    async fn check_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let is_written = |column: &&str| update_by.data.contains_key(*column);
        if !self.columns.iter().any(is_written) {
            return Ok(());
        }
        let stored = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &columns(self.columns))
            .await?;
        for before in stored {
            let mut after = before.clone();
            for column in self.columns {
                if let Some(value) = update_by.data.get(*column) {
                    after.insert((*column).to_string(), value.clone());
                }
            }
            let Some(refusal) = (self.refusal)(&after) else {
                continue;
            };
            let is_as_before = self
                .columns
                .iter()
                .all(|column| is_same(before.get(*column), after.get(*column)));
            if !(self.keeps_stored && is_as_before) {
                return Err(bad(refusal));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for SettingsChecks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.check_create(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        (self.on_update)(&mut update_by.data)?;
        for together in self.together {
            together.check_update(ctx, &mut update_by).await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Every table whose settings are checked here.
const CHECKS: [&[SettingsChecks]; 9] = [
    rules::CHECKS,
    paging::CHECKS,
    periods::CHECKS,
    recurrences::CHECKS,
    monitor_templates::CHECKS,
    scrub_rules::CHECKS,
    secret_keys::CHECKS,
    data_reconciliation::CHECKS,
    slo_records::CHECKS,
];

/// The tables whose settings are checked here.
#[cfg(test)]
pub(crate) fn checked_tables() -> impl Iterator<Item = &'static str> {
    CHECKS.into_iter().flatten().map(|checks| checks.table)
}

/// Registers the checks, after each table's own hooks.
pub(crate) fn register_settings_checks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for checks in CHECKS.into_iter().flatten() {
        registry.register_additional(checks.table, Arc::new(*checks))?;
    }
    for table in service_hours::TABLES {
        registry.register_additional(table, Arc::new(service_hours::ServiceHoursHooks))?;
    }
    registry.register_additional(
        slo_records::POLICY_TIER,
        Arc::new(slo_records::TierThresholdHooks),
    )
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The number `value` is, or the text of one spells.
fn number(value: &Value) -> Option<f64> {
    let is_one = value.is_number()
        || value
            .as_str()
            .is_some_and(|text| !js::trim(text).is_empty());
    Some(js::to_number(value)).filter(|number| is_one && number.is_finite())
}

/// `number` as a whole number of `range`, if it is one.
fn whole(number: f64, range: &RangeInclusive<i64>) -> Option<i64> {
    // Every whole number a setting may have is far below what an `f64` still counts exactly.
    let is_whole = number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0;
    is_whole
        .then_some(number as i64)
        .filter(|number| range.contains(number))
}

/// Whether two values are the same setting: none is none, a number is its text
/// (`isSameValue`), and a date is its moment, whatever form or time zone it is written in.
fn is_same(one: Option<&Value>, other: Option<&Value>) -> bool {
    match [one, other].map(|value| value.filter(|value| !value.is_null())) {
        [None, None] => true,
        [Some(one), Some(other)] => {
            one == other
                || number(one).is_some_and(|one| Some(one) == number(other))
                || read_date(Some(one)).is_some_and(|one| Some(one) == read_date(Some(other)))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What a new `table` record written as `written` is refused with, or how it is saved.
    pub(super) fn saved(
        checks: &[SettingsChecks],
        table: &str,
        written: Value,
    ) -> Result<Value, String> {
        let checks = checks
            .iter()
            .find(|checks| checks.table == table)
            .ok_or_else(|| format!("nothing is checked of {table}"))?;
        let mut data = written.as_object().cloned().unwrap_or_default();
        match checks.check_create(&mut data) {
            Ok(()) => Ok(Value::Object(data)),
            Err(DbError::BadData(refusal)) => Err(refusal),
            Err(other) => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn a_number_is_its_text_a_date_its_moment_and_none_is_none() {
        assert!(is_same(None, Some(&Value::Null)));
        assert!(is_same(Some(&json!(3)), Some(&json!(" 3.0 "))));
        assert!(is_same(Some(&json!("a")), Some(&json!("a"))));
        assert!(!is_same(Some(&json!(0)), None));
        assert!(!is_same(Some(&json!(0)), Some(&json!(false))));
        let ten = json!({ "_type": "DateTime", "value": "2026-12-24T10:00:00.000Z" });
        let is_ten = |other: &str| is_same(Some(&ten), Some(&json!(other)));
        assert!(is_ten("2026-12-24T11:00:00+01:00"));
        assert!(!is_ten("2026-12-24T10:00:00+01:00"));
        assert_eq!(number(&json!("  ")), None);
        assert_eq!(number(&json!(true)), None);
        assert_eq!(whole(30.0, &(1..=30)), Some(30));
        assert_eq!(whole(0.5, &(0..=1)), None);
        assert_eq!(whole(f64::NAN, &(0..=1)), None);
    }

    #[test]
    fn every_table_checked_is_a_table_and_is_checked_once() {
        let mut tables: Vec<&str> = checked_tables().collect();
        let all = tables.len();
        tables.sort_unstable();
        tables.dedup();
        assert_eq!(tables.len(), all);
        for table in tables {
            assert!(ou_db_pg::find_table(table).is_some(), "{table}");
        }
    }
}
