//! Whether a label or owner rule of a data asset matches it, as Node's data asset rule engines'
//! `doesMatchLegacyRule` decides it: by the rule's conditions when it has any, each asked of the
//! column it names ([`RuleQuestions`]), else by its columns - the labels it matches, and
//! patterns on the table's name, store and schema, matched case-insensitively in linear time.

use ou_db_pg::{relation_id, PgRow};
use ou_model_hooks::js::is_falsy;
use ou_model_hooks::rule_matching::RuleQuestions;
use ou_model_hooks::rule_patterns::test_regex;
use serde_json::Value;

/// The legacy columns of a data asset's label and owner rules, which criteria name.
pub const DATA_ASSET_RULE_LEGACY_FIELDS: [&str; 4] = [
    "matchLabels",
    "nameRegexPattern",
    "databaseRegexPattern",
    "schemaRegexPattern",
];

/// What a rule reads of a data asset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataAssetFacts {
    /// Its name.
    pub name: Option<String>,
    /// Its schema's.
    pub schema_name: Option<String>,
    /// Its store's.
    pub data_store_name: Option<String>,
    /// Its labels' ids.
    pub label_ids: Vec<String>,
}

/// `doesMatchLegacyRule`: none where JavaScript throws - labels to match that are no list.
fn matches_legacy(asset: &DataAssetFacts, rule: &PgRow) -> Option<bool> {
    match rule.get("matchLabels") {
        Some(Value::Array(labels)) if !labels.is_empty() => {
            if asset.label_ids.is_empty() {
                return Some(false);
            }
            let wanted: Vec<String> = labels
                .iter()
                .map(|label| relation_id::read(label).unwrap_or_default())
                .collect();
            if !wanted.iter().any(|id| asset.label_ids.contains(id)) {
                return Some(false);
            }
        }
        // A text in place of the labels' list: `.map` is no function of it.
        Some(Value::String(text)) if !text.is_empty() => return None,
        _ => {}
    }
    for (column, value) in [
        ("nameRegexPattern", &asset.name),
        ("databaseRegexPattern", &asset.data_store_name),
        ("schemaRegexPattern", &asset.schema_name),
    ] {
        let pattern = rule.get(column);
        if is_falsy(pattern) {
            continue;
        }
        let matched = match (pattern.and_then(Value::as_str), value) {
            (Some(pattern), Some(value)) if !value.is_empty() => test_regex(pattern, value)
                .unwrap_or_else(|| {
                    tracing::warn!("Invalid regex in table rule: {pattern}");
                    false
                }),
            _ => false,
        };
        if !matched {
            return Some(false);
        }
    }
    Some(true)
}

/// `matchesWithLegacySync`, as a data asset's rules ask it: valid conditions that are an empty
/// list match. None where JavaScript throws on the legacy columns themselves.
pub fn data_asset_rule_matches(asset: &DataAssetFacts, rule: &PgRow) -> Option<bool> {
    RuleQuestions::of(rule, &DATA_ASSET_RULE_LEGACY_FIELDS, true)
        .matches(&|rule| matches_legacy(asset, rule))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asset() -> DataAssetFacts {
        DataAssetFacts {
            name: Some("orders".to_string()),
            schema_name: Some("billing".to_string()),
            data_store_name: Some("Warehouse".to_string()),
            label_ids: vec!["l1".to_string()],
        }
    }

    fn rule(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_legacy_rule_matches_on_every_column_it_sets() {
        let asset = asset();
        assert_eq!(
            data_asset_rule_matches(&asset, &rule(json!({}))),
            Some(true)
        );
        assert_eq!(
            data_asset_rule_matches(&asset, &rule(json!({"nameRegexPattern": "^ORD"}))),
            Some(true)
        );
        assert_eq!(
            data_asset_rule_matches(
                &asset,
                &rule(json!({"nameRegexPattern": "^ord", "schemaRegexPattern": "^hr$"}))
            ),
            Some(false)
        );
        assert_eq!(
            data_asset_rule_matches(&asset, &rule(json!({"matchLabels": [{"_id": "l1"}]}))),
            Some(true)
        );
        assert_eq!(
            data_asset_rule_matches(&asset, &rule(json!({"matchLabels": [{"_id": "l2"}]}))),
            Some(false)
        );
        // A pattern the matcher cannot run matches nothing.
        assert_eq!(
            data_asset_rule_matches(&asset, &rule(json!({"databaseRegexPattern": "(a)\\1"}))),
            Some(false)
        );
    }

    #[test]
    fn criteria_ask_each_condition_of_the_column_it_names() {
        let asset = asset();
        let criteria = |condition: &str, filters: Value| {
            rule(json!({
                "nameRegexPattern": "^never$",
                "criteria": {"schemaVersion": 1, "filterCondition": condition, "filters": filters},
            }))
        };
        let equals = json!({"field": "nameRegexPattern", "operator": "Equals", "value": "Orders"});
        let schema =
            json!({"field": "schemaRegexPattern", "operator": "StartsWith", "value": "hr"});
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("All", json!([equals]))),
            Some(true)
        );
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("All", json!([equals, schema]))),
            Some(false)
        );
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("Any", json!([equals, schema]))),
            Some(true)
        );
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("All", json!([]))),
            Some(true)
        );
        let none_of = json!({"field": "matchLabels", "operator": "HasNoneOf", "value": ["l1"]});
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("All", json!([none_of]))),
            Some(false)
        );
        let glob = json!({"field": "databaseRegexPattern", "operator": "MatchesPattern", "value": "ware*"});
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("All", json!([glob]))),
            Some(true)
        );
        let not_contains =
            json!({"field": "nameRegexPattern", "operator": "DoesNotContain", "value": "der"});
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("All", json!([not_contains]))),
            Some(false)
        );
        // A column the rules have not, and criteria that are not valid, match nothing.
        let unknown = json!({"field": "owner", "operator": "Equals", "value": "x"});
        assert_eq!(
            data_asset_rule_matches(&asset, &criteria("Any", json!([unknown]))),
            Some(false)
        );
        assert_eq!(
            data_asset_rule_matches(
                &asset,
                &rule(
                    json!({"criteria": {"schemaVersion": 2, "filterCondition": "All", "filters": []}})
                )
            ),
            Some(false)
        );
    }
}
