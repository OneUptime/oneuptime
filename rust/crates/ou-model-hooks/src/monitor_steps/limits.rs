//! How much one step of a monitor may ask of each of its checks.
//!
//! A check is judged on every filter of its step, and one on a body looks through all of it, which
//! may be many megabytes: thousands of them would take minutes of a processor each time.

use super::{objects_in, refused, values, FILTERS, RECOVERY_FILTERS};
use crate::js;
use ou_db_pg::DbError;
use serde_json::{Map, Value};

/// The limits are far above what people make. The conditions that OneUptime adds to a network
/// device are about thirty criteria of a filter or two each, and the Dashboard asks for what a
/// filter looks for on a single line.
const MAX_CRITERIA_OF_STEP: usize = 500;
/// Those of all criteria of a step, the filters they recover by among them.
const MAX_FILTERS_OF_STEP: usize = 1_000;
const MAX_FILTER_VALUE_LENGTH: usize = 10_000;

/// Refuses steps that ask too much, in words that say what to change.
pub(super) fn check(steps: &Value) -> Result<(), DbError> {
    objects_in(steps, "monitorStepsInstanceArray").try_for_each(check_step)
}

fn check_step(step: &Map<String, Value>) -> Result<(), DbError> {
    let criteria = || {
        let criteria = step.get("monitorCriteria").into_iter();
        criteria.flat_map(|criteria| objects_in(criteria, "monitorCriteriaInstanceArray"))
    };
    let count = criteria().count();
    if count > MAX_CRITERIA_OF_STEP {
        return Err(refused(format!(
            "A monitor step can have at most {MAX_CRITERIA_OF_STEP} criteria, and one of these has {count}. Split them across more monitors."
        )));
    }
    let mut count = 0;
    for criteria in criteria() {
        for key in [FILTERS, RECOVERY_FILTERS] {
            let filters = criteria.get(key).and_then(Value::as_array);
            for (index, filter) in filters.into_iter().flatten().enumerate() {
                count += 1;
                let length = filter.get("value").map_or(0, length_of);
                if length > MAX_FILTER_VALUE_LENGTH {
                    let name = criteria.get("name").and_then(Value::as_str);
                    let name = values::quoted(name.unwrap_or_default());
                    return Err(refused(format!(
                        "Criteria {name}: {key}[{index}].value has {length} characters, and a filter's value can have at most {MAX_FILTER_VALUE_LENGTH}. Use a shorter one."
                    )));
                }
            }
        }
    }
    if count > MAX_FILTERS_OF_STEP {
        return Err(refused(format!(
            "The criteria of a monitor step can have at most {MAX_FILTERS_OF_STEP} filters together, and those of one of these steps have {count}. Split them across more monitors."
        )));
    }
    Ok(())
}

/// How many characters a check compares for what a filter looks for.
fn length_of(value: &Value) -> usize {
    match value {
        Value::String(text) => js::length(text),
        value => js::length(&value.to_string()),
    }
}
