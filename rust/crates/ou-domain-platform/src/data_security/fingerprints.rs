//! The fingerprints a store keeps of what its scans found: of each data type the one of the last
//! scan that found it with High confidence, and when that was. One counts as long as a finding
//! does, so a store that no longer holds a data type is no copy of another store for good.

use super::checks::FINDING_FRESHNESS_IN_DAYS;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const SLOTS: &str = "slots";
const FOUND_AT: &str = "foundAt";

/// A store's fingerprint of one data type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fingerprint<'a> {
    pub(super) slots: &'a [Value],
    /// When a scan last found the data type.
    pub(super) found_at: DateTime<Utc>,
}

/// What a store keeps of a data type that a scan found at `found_at`.
pub(super) fn kept(slots: &Value, found_at: DateTime<Utc>) -> Value {
    json!({
        FOUND_AT: found_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        SLOTS: slots,
    })
}

/// The fingerprints in `column` that count at `now`, by data type. One kept without its time was
/// found by the store's last scan, at `scanned_at`, or by one before that.
pub(super) fn counted(
    column: Option<&Value>,
    scanned_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> BTreeMap<&str, Fingerprint<'_>> {
    let since = now - Duration::days(FINDING_FRESHNESS_IN_DAYS);
    column
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(data_type_id, value)| {
            let slots = value.get(SLOTS).unwrap_or(value).as_array()?;
            let found_at = value
                .get(FOUND_AT)
                .and_then(Value::as_str)
                .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&Utc))
                .or(scanned_at)
                .unwrap_or(now);
            let found = Fingerprint { slots, found_at };
            (found_at >= since).then_some((data_type_id.as_str(), found))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fingerprint_counts_for_thirty_days_after_a_scan_found_its_data_type() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let ago = |days: i64| now - Duration::days(days);
        let slots = json!([1, 2, 3]);
        let column = json!({
            "credit-card-number": kept(&slots, ago(31)),
            "email-address": kept(&slots, ago(30)),
            "us-ssn": kept(&slots, ago(2)),
            // As versions before this one keep it.
            "iban": slots,
            "phone-number": "nothing",
        });
        let of = |scanned_at| -> Vec<(&str, DateTime<Utc>)> {
            counted(Some(&column), scanned_at, now)
                .into_iter()
                .inspect(|(_, found)| assert_eq!(found.slots, [json!(1), json!(2), json!(3)]))
                .map(|(id, found)| (id, found.found_at))
                .collect()
        };
        let (email, ssn) = (("email-address", ago(30)), ("us-ssn", ago(2)));
        assert_eq!(of(Some(ago(5))), [email, ("iban", ago(5)), ssn]);
        assert_eq!(of(Some(ago(31))), [email, ssn]);
        assert_eq!(of(None), [email, ("iban", now), ssn]);
        assert!(counted(None, None, now).is_empty());
    }
}
