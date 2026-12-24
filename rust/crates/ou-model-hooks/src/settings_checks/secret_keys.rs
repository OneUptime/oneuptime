//! The keys somebody may change: what reports to a record names one by its ID.

use super::{bad, Check, SettingsChecks};
use crate::js;
use ou_db_pg::{relation_id, DbError, PgRow, EXAMPLE_UUID};
use uuid::Uuid;

pub(super) const CHECKS: &[SettingsChecks] = &[
    changed("Monitor", |data| {
        are_ids(
            data,
            &[
                "serverMonitorSecretKey",
                "incomingRequestSecretKey",
                "incomingEmailSecretKey",
            ],
        )
    }),
    changed("TelemetryIngestionKey", |data| {
        are_ids(data, &["secretKey"])
    }),
    changed("Workflow", |data| {
        are_ids(data, &["incomingEmailSecretKey"])
    }),
];

/// A check of changes alone: a new record's keys are OneUptime's own.
const fn changed(table: &'static str, on_update: Check) -> SettingsChecks {
    SettingsChecks {
        table,
        on_create: |_| Ok(()),
        on_update,
        together: &[],
    }
}

/// Refuses a key that is no ID, by which nothing could be recognized
/// (`UUIDColumnFilter.normalizeWrittenValue`).
fn are_ids(data: &PgRow, keys: &[&str]) -> Result<(), DbError> {
    for key in keys {
        let Some(sent) = data.get(*key).filter(|sent| !sent.is_null() && *sent != "") else {
            continue;
        };
        if relation_id::read(sent).is_none_or(|id| Uuid::try_parse(&id).is_err()) {
            return Err(bad(format!(
                "Invalid ID for \"{key}\" in the data: {}. An ID is a UUID, such as \"{EXAMPLE_UUID}\".",
                js::refused_value(&sent.to_string())
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_key_somebody_sets_is_an_id() {
        let refusal = |key: serde_json::Value| {
            let mut data = PgRow::new();
            data.insert("secretKey".to_string(), key);
            are_ids(&data, &["secretKey"])
                .err()
                .map(|refusal| refusal.to_string())
        };
        for key in [
            json!("7b1d4c1e-5a0f-4b57-9d8e-2f6a1c3b4d5e"),
            json!({ "_type": "ObjectID", "value": "7B1D4C1E5A0F4B579D8E2F6A1C3B4D5E" }),
            json!(""),
            json!(null),
        ] {
            assert_eq!(refusal(key.clone()), None, "{key}");
        }
        for key in [json!("my-key"), json!(" "), json!(5), json!({})] {
            let why = refusal(key.clone()).unwrap_or_default();
            assert!(
                why.contains(&format!(
                    "Invalid ID for \"secretKey\" in the data: {key}. An ID is a UUID, such as"
                )),
                "{key}: {why}"
            );
        }
    }
}
