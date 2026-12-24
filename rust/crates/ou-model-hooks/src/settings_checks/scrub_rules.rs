//! What a rule that hides personal data from logs or spans is to look at: a field ingest does
//! not know is a rule that hides nothing (`ScrubRuleValidation`).

use super::{SettingsChecks, Together};
use crate::js;
use ou_db_pg::PgRow;
use serde_json::Value;

pub(super) const CHECKS: &[SettingsChecks] = &[
    SettingsChecks::of("LogScrubRule", |_| Ok(())).and_together(&[Together {
        columns: COLUMNS,
        refusal: |rule| fields_refusal(rule, "logs", &["body", "attributes", "both"]),
        keeps_stored: true,
    }]),
    SettingsChecks::of("TraceScrubRule", |_| Ok(())).and_together(&[Together {
        columns: COLUMNS,
        refusal: |rule| fields_refusal(rule, "spans", &["name", "attributes", "events", "all"]),
        keeps_stored: true,
    }]),
];

const COLUMNS: &[&str] = &["patternType", "fieldsToScrub"];

/// Why ingest finds none of the fields `rule` names, if it does not. A rule for sensitive keys
/// looks at every attribute, whatever it names.
fn fields_refusal(rule: &PgRow, records: &str, known: &[&str]) -> Option<String> {
    let text = |column: &str| rule.get(column).and_then(Value::as_str);
    let fields = rule
        .get("fieldsToScrub")
        .filter(|fields| !fields.is_null())?;
    // As ingest reads them: "Body" is none of its fields.
    let is_one = |fields: &str| known.contains(&fields);
    if text("fieldsToScrub").is_some_and(is_one) || text("patternType") == Some("sensitiveKeys") {
        return None;
    }
    Some(format!(
        "Fields to scrub \"{}\" is not one ingest knows, so the rule would scrub none of your {records}' fields. Use one of {}.",
        js::to_string(fields),
        known.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;
    use serde_json::json;

    #[test]
    fn a_scrub_rule_looks_at_fields_there_are() {
        let refusal = |table: &str, rule: Value| saved(CHECKS, table, rule).err();
        let email = |fields: Value| json!({ "patternType": "email", "fieldsToScrub": fields });
        for fields in [Value::Null, json!("body"), json!("both")] {
            assert_eq!(
                refusal("LogScrubRule", email(fields.clone())),
                None,
                "{fields}"
            );
        }
        for (fields, named) in [
            (json!(""), ""),
            (json!("   "), "   "),
            (json!(12345), "12345"),
            (json!("name"), "name"),
            (json!("Body"), "Body"),
            (json!(" both "), " both "),
        ] {
            let sentence = format!("Fields to scrub \"{named}\" is not one ingest knows, so the rule would scrub none of your logs' fields. Use one of body, attributes, both.");
            assert_eq!(refusal("LogScrubRule", email(fields)), Some(sentence));
        }
        assert_eq!(refusal("TraceScrubRule", email(json!("events"))), None);
        assert_eq!(
            refusal("TraceScrubRule", email(json!("body"))).as_deref(),
            Some("Fields to scrub \"body\" is not one ingest knows, so the rule would scrub none of your spans' fields. Use one of name, attributes, events, all.")
        );
        let keys = json!({ "patternType": "sensitiveKeys", "fieldsToScrub": "body" });
        assert_eq!(refusal("TraceScrubRule", keys), None);
    }
}
