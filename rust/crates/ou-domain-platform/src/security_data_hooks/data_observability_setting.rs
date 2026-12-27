//! `DataObservabilitySettingService`'s create and update hooks (Node's
//! `DataObservabilitySettingService.ts` at `9d77202ce4e`): a project's Data Observability
//! settings, one row. The most a check may read is a whole number of GB in range, and a
//! project keeps the failing rows its checks found only while it chooses to: turning that off
//! deletes what its checks kept, in the same transaction.

use crate::kept_by_choice::KeptByChoice;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use serde_json::Value;

/// The least a check may be let read, in GB (`MIN_GIGABYTES_SCANNED_PER_CHECK`).
pub const MIN_GIGABYTES_SCANNED_PER_CHECK: i64 = 1;

/// The most a check may be let read, in GB (`MAX_GIGABYTES_SCANNED_PER_CHECK`).
pub const MAX_GIGABYTES_SCANNED_PER_CHECK: i64 = 10_000;

/// `checkValues`: the most a check may read, when the write sets it, is a whole number of GB
/// in range.
pub fn check_values(data: &PgRow) -> Result<(), DbError> {
    let in_range = |gigabytes: f64| {
        gigabytes.is_finite()
            && gigabytes.fract() == 0.0
            && gigabytes >= MIN_GIGABYTES_SCANNED_PER_CHECK as f64
            && gigabytes <= MAX_GIGABYTES_SCANNED_PER_CHECK as f64
    };
    match data.get("maxGigabytesScannedPerCheck") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Number(gigabytes)) if gigabytes.as_f64().is_some_and(in_range) => Ok(()),
        Some(_) => Err(DbError::BadData(format!(
            "The most a check may read is a whole number of GB from {MIN_GIGABYTES_SCANNED_PER_CHECK} to {MAX_GIGABYTES_SCANNED_PER_CHECK}."
        ))),
    }
}

/// `DataObservabilitySettingService`'s hooks.
#[derive(Debug, Clone, Copy)]
pub struct DataObservabilitySettingHooks;

#[async_trait]
impl ModelHooks for DataObservabilitySettingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_values(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_values(&update_by.data)?;
        KeptByChoice::FailingRows.go_with(&mut update_by);
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map};

    fn checked(value: Value) -> Result<(), String> {
        let data = Map::from_iter([("maxGigabytesScannedPerCheck".to_string(), value)]);
        check_values(&data).map_err(|error| error.to_string())
    }

    #[test]
    fn the_most_a_check_reads_is_a_whole_number_of_gigabytes_in_range() {
        assert!(check_values(&Map::new()).is_ok());
        assert!(checked(json!(null)).is_ok());
        assert!(checked(json!(1)).is_ok());
        assert!(checked(json!(10_000)).is_ok());
        assert!(checked(json!(25.0)).is_ok());
        let refused = "The most a check may read is a whole number of GB from 1 to 10000.";
        for value in [
            json!(0),
            json!(10_001),
            json!(2.5),
            json!(-3),
            json!("5"),
            json!(true),
        ] {
            assert!(
                checked(value.clone())
                    .err()
                    .is_some_and(|message| message.contains(refused)),
                "{value}"
            );
        }
    }
}
