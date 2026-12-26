//! The key that active hours (`RestrictionTimes`) name their type under: the `restrictionTimes`
//! of an on-call schedule's layer, the `workingHours` of an on-call rule and the `activeHours`
//! of a monitor's criteria.
//!
//! It was spelled `restictionType` once, and clients and Terraform configurations from before
//! OneUptime 18 know only that. Writes read either spelling for good.

use crate::ObjectType;
use serde_json::Value;

/// The key, as it is stored.
pub const RESTRICTION_TYPE_KEY: &str = "restrictionType";

/// Its older spelling, without the second "r".
pub const LEGACY_RESTRICTION_TYPE_KEY: &str = "restictionType";

/// The keys an answer gives the type under. The older spelling is deprecated and leaves this
/// list, the one place it is sent from, with the first major version released on or after
/// 1 June 2027.
pub const RESTRICTION_TYPE_KEYS_IN_ANSWERS: [&str; 2] =
    [RESTRICTION_TYPE_KEY, LEGACY_RESTRICTION_TYPE_KEY];

/// The types active hours can have.
const RESTRICTION_TYPES: [&str; 3] = ["None", "Daily", "Weekly"];

/// What an answer gives for a stored value: active hours with their type under each of
/// [`RESTRICTION_TYPE_KEYS_IN_ANSWERS`], and any other value as it is.
pub fn restriction_type_in_answer(mut value: Value) -> Value {
    let kind = value.get("_type").and_then(Value::as_str);
    if kind != Some(ObjectType::RestrictionTimes.as_str()) {
        return value;
    }
    if let Some(hours) = value.get_mut("value").and_then(Value::as_object_mut) {
        let named = [RESTRICTION_TYPE_KEY, LEGACY_RESTRICTION_TYPE_KEY]
            .iter()
            .filter_map(|key| hours.get(*key)?.as_str())
            .find(|named| RESTRICTION_TYPES.contains(named))
            .map(str::to_string);
        if let Some(named) = named {
            hours.remove(LEGACY_RESTRICTION_TYPE_KEY);
            for key in RESTRICTION_TYPE_KEYS_IN_ANSWERS {
                hours.insert(key.to_string(), Value::String(named.clone()));
            }
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hours(value: Value) -> Value {
        json!({ "_type": "RestrictionTimes", "value": value })
    }

    #[test]
    fn an_answer_names_the_type_under_both_spellings() {
        for named in RESTRICTION_TYPES {
            let answered = hours(json!({
                "restrictionType": named, "restictionType": named, "weeklyRestrictionTimes": [],
            }));
            for stored in [
                json!({ "restrictionType": named, "weeklyRestrictionTimes": [] }),
                json!({ "restictionType": named, "weeklyRestrictionTimes": [] }),
                json!({ "restrictionType": "x", "restictionType": named, "weeklyRestrictionTimes": [] }),
            ] {
                let answer = restriction_type_in_answer(hours(stored));
                assert_eq!(answer, answered);
                assert_eq!(restriction_type_in_answer(answer), answered);
            }
        }
        // The name it is stored under is the one that counts.
        let both = json!({ "restrictionType": "Daily", "restictionType": "None" });
        assert_eq!(
            restriction_type_in_answer(hours(both)),
            hours(json!({ "restrictionType": "Daily", "restictionType": "Daily" }))
        );
    }

    #[test]
    fn a_value_that_names_no_type_stays_as_it_is() {
        for kept in [
            hours(json!({ "weeklyRestrictionTimes": [] })),
            hours(json!({ "restrictionType": 5 })),
            hours(Value::Null),
            json!({ "_type": "RestrictionTimes" }),
            json!({ "_type": "Recurring", "value": { "restrictionType": "Daily" } }),
            json!({ "restrictionType": "Daily" }),
            json!("Daily"),
            Value::Null,
        ] {
            assert_eq!(restriction_type_in_answer(kept.clone()), kept);
        }
    }
}
