//! The filters of a monitor on the attributes of the logs, spans, data points and profiles it
//! judges.
//!
//! The Dashboard saves "is" as the bare value, and every other operator as
//! `{"_type": "NotEqual", "value": …}` (`DictionaryFilterOperator.ts`); several filters on one
//! attribute are a list of them. A filter takes the rows that the Logs, Traces and Metrics pages
//! show for it (`StatementGenerator.ts`): an attribute that a row does not have reads as empty, and
//! one that is searched for a text is found under its name in any case.
//!
//! A filter with an operator that does not exist, which only a request to the API can hold, takes
//! no row there. A monitor that never sees anything looks well, so it says that it is not checked.
//!
//! A filter on an address finds it where a scrub rule of the project hashed it, as those pages do.

use ou_config::js;
use ou_db_ch::{escape_ilike_pattern, glob_to_like_pattern};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::criteria::NotJudged;
use crate::evaluator::{HashedAddresses, LookedFor};
use crate::infra_scoping::ch_quote;

/// The filters on attributes that a step, or one query of it, is saved with.
pub(super) fn attributes_of(saved: &Map<String, Value>) -> Option<&Map<String, Value>> {
    saved.get("attributes")?.as_object()
}

/// The attributes of the log that resolves a group of a log monitor. A row of the form that was
/// left blank asks for nothing, and without any a group resolves when its logs stop
/// (`MonitorStepLogMonitorUtil.getResolvedByAttributes`).
pub(super) fn resolved_by(saved: &Map<String, Value>) -> Map<String, Value> {
    let rows = saved.get("resolvedByAttributes").and_then(Value::as_object);
    rows.into_iter()
        .flatten()
        .filter(|(_, value)| value.is_string() || value.is_number() || value.is_boolean())
        .map(|(attribute, value)| (attribute.trim(), js::value_to_string(value)))
        .filter(|(attribute, value)| !attribute.is_empty() && !value.trim().is_empty())
        .map(|(attribute, value)| (attribute.to_string(), json!(value.trim())))
        .collect()
}

/// The values that the filters ask `attribute` to be one of; `None` when they take others too.
pub(super) fn values_asked_for(
    filters: Option<&Map<String, Value>>,
    attribute: &str,
) -> Option<Vec<String>> {
    let values = match filters?.get(attribute)? {
        Value::Null | Value::Array(_) => return None,
        Value::Object(saved) => match Operator::deserialize(saved.get("_type")?).ok()? {
            Operator::EqualTo | Operator::Includes => texts(saved.get("value")),
            _ => return None,
        },
        is => vec![js::value_to_string(is)],
    };
    (!values.is_empty()).then_some(values)
}

/// The conditions of a monitor's filters on attributes. A row has to meet all of them.
pub(super) fn attribute_clauses(
    filters: Option<&Map<String, Value>>,
) -> Result<Vec<String>, NotJudged> {
    attribute_clauses_with(filters, &HashedAddresses::default())
}

/// The same for logs, spans and exceptions, in which a scrub rule may have hashed addresses.
pub(super) fn attribute_clauses_with(
    filters: Option<&Map<String, Value>>,
    hashed: &HashedAddresses,
) -> Result<Vec<String>, NotJudged> {
    let mut clauses = Vec::new();
    for (attribute, filter) in filters.into_iter().flatten() {
        if attribute.trim().is_empty() {
            continue;
        }
        match filter.as_array() {
            Some(several) if several.iter().any(Value::is_object) => {
                for one in several {
                    clauses.extend(clause_of(attribute, one, hashed)?);
                }
            }
            _ => clauses.extend(clause_of(attribute, filter, hashed)?),
        }
    }
    Ok(clauses)
}

/// The condition of one filter; none for a filter that takes every row.
fn clause_of(
    attribute: &str,
    filter: &Value,
    hashed: &HashedAddresses,
) -> Result<Option<String>, NotJudged> {
    let held = format!("attributes[{}]", ch_quote(attribute));
    // What compares with one text compares with a list of them when a token stands for it too.
    let compared_with =
        |looked_for: &LookedFor, [one, several]: [&str; 2]| match &looked_for.texts[..] {
            [text] => format!("{held} {one} {}", looked_for.quoted(text)),
            _ => format!("{held} {several} {}", looked_for.listed()),
        };
    let Some(saved) = filter.as_object() else {
        let wanted = hashed.among(vec![js::value_to_string(filter)]);
        return Ok((!filter.is_null()).then(|| compared_with(&wanted, ["=", "IN"])));
    };
    let name = saved.get("_type").cloned().unwrap_or_default();
    let Ok(operator) = Operator::deserialize(&name) else {
        return Err(NotJudged(format!(
            "The filter on the attribute \"{attribute}\" has an operator that does not exist: {name}."
        )));
    };
    let value = saved.get("value");
    // A text is looked for under every spelling of the attribute's name: a person typed both.
    let matches_any = |looked_for: &LookedFor, pattern_of: fn(&str) -> String| {
        let any: Vec<String> = looked_for
            .texts
            .iter()
            .map(|text| format!("v ILIKE {}", looked_for.quoted(&pattern_of(text))))
            .collect();
        format!(
            "arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8({}) AND ({}), \
             mapKeys(attributes), mapValues(attributes))",
            ch_quote(attribute),
            any.join(" OR ")
        )
    };
    let held_within = |text: &str| format!("%{}%", escape_ilike_pattern(text));
    // What is no number is neither above nor below one.
    let compared = |sign: &str| format!("toFloat64OrNull({held}) {sign} {:?}", number(value));
    let one = hashed.among(vec![text(value)]);
    let several = hashed.among(texts(value));
    Ok(Some(match operator {
        Operator::EqualTo => compared_with(&one, ["=", "IN"]),
        Operator::NotEqual => compared_with(&one, ["!=", "NOT IN"]),
        Operator::IsNull => format!("{held} = ''"),
        Operator::NotNull => format!("{held} != ''"),
        // Nothing chosen is no filter.
        Operator::Includes
        | Operator::IncludesNone
        | Operator::Wildcard
        | Operator::NotWildcard
            if several.texts.is_empty() =>
        {
            return Ok(None);
        }
        Operator::Includes => format!("{held} IN {}", several.listed()),
        Operator::IncludesNone => format!("{held} NOT IN {}", several.listed()),
        Operator::Search => matches_any(&one, held_within),
        Operator::NotContains => format!("NOT {}", matches_any(&one, held_within)),
        Operator::StartsWith => {
            matches_any(&one, |text| format!("{}%", escape_ilike_pattern(text)))
        }
        Operator::EndsWith => matches_any(&one, |text| format!("%{}", escape_ilike_pattern(text))),
        Operator::Wildcard => matches_any(&several, glob_to_like_pattern),
        Operator::NotWildcard => format!("NOT {}", matches_any(&several, glob_to_like_pattern)),
        Operator::GreaterThan => compared(">"),
        Operator::GreaterThanOrEqual => compared(">="),
        Operator::LessThan => compared("<"),
        Operator::LessThanOrEqual => compared("<="),
    }))
}

/// What a filter other than "is" asks, by the name it is saved under.
#[derive(Deserialize)]
enum Operator {
    #[serde(alias = "ObjectID")]
    EqualTo,
    NotEqual,
    IsNull,
    NotNull,
    Includes,
    IncludesNone,
    Search,
    NotContains,
    StartsWith,
    EndsWith,
    Wildcard,
    NotWildcard,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
}

/// The text a filter compares with, empty when it holds none.
fn text(value: Option<&Value>) -> String {
    value
        .filter(|value| !value.is_null())
        .map(js::value_to_string)
        .unwrap_or_default()
}

/// The texts of a filter on several.
fn texts(value: Option<&Value>) -> Vec<String> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(several)) => several.iter().map(|one| text(Some(one))).collect(),
        one => vec![text(one)],
    }
}

/// The number a filter compares with: a blank is 0, as it is where the filter is written.
fn number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(_) => js::number(&text(value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each operator takes is asked of ClickHouse in `tests/integration/attribute_filters.rs`.
    #[test]
    fn a_filter_that_says_nothing_takes_every_row() {
        for nothing in [
            json!({}),
            json!({ "tier": null }),
            json!({ " ": "gold" }),
            json!({ "tier": { "_type": "Includes", "value": [] } }),
            json!({ "tier": { "_type": "NotWildcard", "value": null } }),
        ] {
            let clauses = attribute_clauses(nothing.as_object());
            assert_eq!(clauses, Ok(Vec::new()), "{nothing}");
        }
        assert_eq!(attribute_clauses(None), Ok(Vec::new()));
    }

    #[test]
    fn the_values_an_attribute_may_have_are_known_when_the_filter_names_them() {
        for (filter, values) in [
            (json!("a"), Some(vec!["a"])),
            (json!({ "_type": "EqualTo", "value": "a" }), Some(vec!["a"])),
            (
                json!({ "_type": "Includes", "value": ["a", "b"] }),
                Some(vec!["a", "b"]),
            ),
            (json!({ "_type": "Includes", "value": [] }), None),
            (json!({ "_type": "NotEqual", "value": "a" }), None),
            (json!(["a", { "_type": "Search", "value": "b" }]), None),
            (json!(null), None),
        ] {
            let filters = json!({ "tier": filter });
            let asked = values_asked_for(filters.as_object(), "tier");
            let values = values.map(|values| values.into_iter().map(str::to_string).collect());
            assert_eq!(asked, values, "{filters}");
        }
        assert_eq!(values_asked_for(None, "tier"), None);
    }

    #[test]
    fn a_filter_with_an_operator_that_does_not_exist_is_refused() {
        for (filter, named) in [
            (
                json!({ "_type": "NotEquals", "value": "gold" }),
                "\"NotEquals\"",
            ),
            (json!({ "value": "gold" }), "null"),
            (
                json!([{ "_type": "Search", "value": "gold" }, { "_type": "Not" }]),
                "\"Not\"",
            ),
        ] {
            let filters = json!({ "tier": filter });
            let refused = attribute_clauses(filters.as_object()).map_err(|reason| reason.0);
            let said = format!(
                "The filter on the attribute \"tier\" has an operator that does not exist: {named}."
            );
            assert_eq!(refused, Err(said), "{filters}");
        }
    }

    #[test]
    fn a_text_is_quoted_where_it_is_compared() {
        let filters = json!({
            "it's": "O'Neil\\",
            "tier": [
                { "_type": "Search", "value": "50%_'" },
                { "_type": "LessThan", "value": "1e3" },
            ],
        });
        assert_eq!(
            attribute_clauses(filters.as_object()).unwrap_or_default(),
            [
                r"attributes['it\'s'] = 'O\'Neil\\'",
                r"arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8('tier') AND (v ILIKE '%50\\%\\_\'%'), mapKeys(attributes), mapValues(attributes))",
                "toFloat64OrNull(attributes['tier']) < 1000.0",
            ]
        );
    }
}
