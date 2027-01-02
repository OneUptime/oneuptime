//! The filters of a monitor on the attributes of the logs, spans, data points and profiles it
//! judges.
//!
//! The Dashboard saves "is" as the bare value, and every other operator as
//! `{"_type": "NotEqual", "value": …}` (`DictionaryFilterOperator.ts`); several filters on one
//! attribute are a list of them. A filter takes the rows that the Logs, Traces and Metrics pages
//! show for it (`StatementGenerator.ts`): an attribute that a row does not have itself is its
//! resource's, one that neither has reads as empty, and one that is searched for a text is found
//! under its name in any case.
//!
//! A filter with an operator that does not exist, which only a request to the API can hold, takes
//! no row there. A monitor that never sees anything looks well, so it says that it is not checked.
//! So does one with more patterns than ClickHouse is sure to read.
//!
//! A filter on an address finds it where a scrub rule of the project hashed it, as those pages do.

use ou_config::js;
use ou_db_ch::{
    check_pattern_length, escape_ilike_pattern, is_found_fast, resource_attribute_key, AnyPattern,
    PatternsTooLong,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::criteria::NotJudged;
use crate::evaluator::{HashedAddresses, LookedFor};
use crate::infra_scoping::{attribute_of_row, ch_quote};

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

/// The same for logs, spans and exceptions, in which a scrub rule may have hashed addresses. What
/// searches a text comes after what compares a value: for that ClickHouse asks its indexes, and how
/// long a search took would tell what those say of the rows of others.
pub(super) fn attribute_clauses_with(
    filters: Option<&Map<String, Value>>,
    hashed: &HashedAddresses,
) -> Result<Vec<String>, NotJudged> {
    let mut clauses: Vec<(bool, String)> = Vec::new();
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
    clauses.sort_by_key(|(searches, _)| *searches);
    Ok(clauses.into_iter().map(|(_, clause)| clause).collect())
}

/// The conditions `of_attributes`, and that `column` has the text `looked_for` in it: before them
/// if it is found fast, as a row's attributes take the longest to read, and else after them.
pub(super) fn with_search(
    column: &str,
    looked_for: Option<&str>,
    hashed: &HashedAddresses,
    mut of_attributes: Vec<String>,
) -> Vec<String> {
    if let Some(text) = looked_for {
        let place = if is_found_fast(text) {
            0
        } else {
            of_attributes.len()
        };
        let has_it = hashed.among(vec![text.to_string()]).held_in(column);
        of_attributes.insert(place, has_it);
    }
    of_attributes
}

/// Whether one filter searches a text, and its condition; none for a filter that takes every row.
fn clause_of(
    attribute: &str,
    filter: &Value,
    hashed: &HashedAddresses,
) -> Result<Option<(bool, String)>, NotJudged> {
    let own = ch_quote(attribute);
    let of_resource = resource_attribute_key(attribute).map(|key| ch_quote(&key));
    let held = attribute_of_row("attributes", attribute);
    // What compares with one text compares with a list of them when a token stands for it too.
    let compared_with =
        |looked_for: &LookedFor, [one, several]: [&str; 2]| match &looked_for.texts[..] {
            [text] => format!("{held} {one} {}", looked_for.quoted(text)),
            _ => format!("{held} {several} {}", looked_for.listed()),
        };
    // The index of the values is not asked for one that may stand under either of two names, so
    // the rows without it under any name are left out first.
    let is_one_of = |looked_for: &LookedFor| {
        let compared = compared_with(looked_for, ["=", "IN"]);
        if of_resource.is_none() || looked_for.texts.iter().any(String::is_empty) {
            return compared;
        }
        let texts = looked_for.as_array();
        format!("(indexHint(hasAny(mapValues(attributes), {texts})) AND {compared})")
    };
    let Some(saved) = filter.as_object() else {
        let wanted = hashed.among(vec![js::value_to_string(filter)]);
        return Ok((!filter.is_null()).then(|| (false, is_one_of(&wanted))));
    };
    let name = saved.get("_type").cloned().unwrap_or_default();
    let Ok(operator) = Operator::deserialize(&name) else {
        return Err(NotJudged(format!(
            "The filter on the attribute \"{attribute}\" has an operator that does not exist: {name}."
        )));
    };
    let value = saved.get("value");
    // A text is looked for under every spelling of the attribute's name: a person typed both.
    let has_one_that = |matches: String| {
        let is_named = format!("lowerUTF8(k) = lowerUTF8({own})");
        let is_named = match &of_resource {
            None => is_named,
            Some(of_resource) => format!(
                "({is_named} OR (NOT mapContains(attributes, {own}) \
                 AND lowerUTF8(k) = lowerUTF8({of_resource})))"
            ),
        };
        format!(
            "arrayExists((k, v) -> {is_named} AND ({matches}), \
             mapKeys(attributes), mapValues(attributes))"
        )
    };
    let matches_any = |looked_for: &LookedFor, pattern_of: fn(&str) -> String| {
        let any: Vec<String> = looked_for
            .texts
            .iter()
            .map(|text| format!("v ILIKE {}", looked_for.quoted(&pattern_of(text))))
            .collect();
        has_one_that(any.join(" OR "))
    };
    let too_long = |problem: PatternsTooLong| {
        NotJudged(format!(
            "The filter on the attribute \"{attribute}\" is too long. {problem}"
        ))
    };
    let is_like_any = |looked_for: &LookedFor| {
        let matches = match AnyPattern::of_globs(&looked_for.texts).map_err(too_long)? {
            AnyPattern::Like(like) => format!("v ILIKE {}", looked_for.quoted(&like)),
            AnyPattern::Regex(regex) => format!("match(v, {})", looked_for.quoted(&regex)),
        };
        Ok::<String, NotJudged>(has_one_that(matches))
    };
    let held_within = |text: &str| format!("%{}%", escape_ilike_pattern(text));
    // What is no number is neither above nor below one.
    let compared = |sign: &str| format!("toFloat64OrNull({held}) {sign} {:?}", number(value));
    let one = hashed.among(vec![text(value)]);
    let several = hashed.among(texts(value));
    if matches!(operator, Operator::StartsWith | Operator::EndsWith) {
        check_pattern_length(one.texts.iter().map(String::as_str)).map_err(too_long)?;
    }
    let searches = matches!(
        operator,
        Operator::Search
            | Operator::NotContains
            | Operator::StartsWith
            | Operator::EndsWith
            | Operator::Wildcard
            | Operator::NotWildcard
    );
    let condition = match operator {
        Operator::EqualTo => is_one_of(&one),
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
        Operator::Includes => is_one_of(&several),
        Operator::IncludesNone => format!("{held} NOT IN {}", several.listed()),
        Operator::Search => matches_any(&one, held_within),
        Operator::NotContains => format!("NOT {}", matches_any(&one, held_within)),
        Operator::StartsWith => {
            matches_any(&one, |text| format!("{}%", escape_ilike_pattern(text)))
        }
        Operator::EndsWith => matches_any(&one, |text| format!("%{}", escape_ilike_pattern(text))),
        Operator::Wildcard => is_like_any(&several)?,
        Operator::NotWildcard => format!("NOT {}", is_like_any(&several)?),
        Operator::GreaterThan => compared(">"),
        Operator::GreaterThanOrEqual => compared(">="),
        Operator::LessThan => compared("<"),
        Operator::LessThanOrEqual => compared("<="),
    };
    Ok(Some((searches, condition)))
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
    use ou_db_ch::MAX_PATTERN_CHARACTERS;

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
                r"(indexHint(hasAny(mapValues(attributes), ['O\'Neil\\'])) AND if(mapContains(attributes, 'it\'s'), attributes['it\'s'], attributes['resource.it\'s']) = 'O\'Neil\\')",
                "toFloat64OrNull(if(mapContains(attributes, 'tier'), attributes['tier'], attributes['resource.tier'])) < 1000.0",
                r"arrayExists((k, v) -> (lowerUTF8(k) = lowerUTF8('tier') OR (NOT mapContains(attributes, 'tier') AND lowerUTF8(k) = lowerUTF8('resource.tier'))) AND (v ILIKE '%50\\%\\_\'%'), mapKeys(attributes), mapValues(attributes))",
            ]
        );
    }

    #[test]
    fn a_filter_with_more_patterns_than_clickhouse_is_sure_to_read_is_refused() {
        let long = "a".repeat(MAX_PATTERN_CHARACTERS);
        for (operator, most, more) in [
            ("StartsWith", json!(long), json!(format!("{long}a"))),
            ("EndsWith", json!(long), json!(format!("{long}a"))),
            ("Wildcard", json!([long]), json!([long, "a"])),
            ("NotWildcard", json!(long), json!(["a", long])),
        ] {
            let filters = |value: Value| json!({ "tier": { "_type": operator, "value": value } });
            assert!(attribute_clauses(filters(most).as_object()).is_ok());
            let refused = attribute_clauses(filters(more).as_object()).map_err(|reason| reason.0);
            let said = "The filter on the attribute \"tier\" is too long. The patterns of one filter \
                        cannot have more than 20,000 characters together. Use fewer or shorter ones.";
            assert_eq!(refused, Err(said.to_string()), "{operator}");
        }
        // A text that may stand anywhere is searched, and not matched as a pattern.
        let filters = json!({ "tier": { "_type": "Search", "value": format!("{long}a") } });
        assert!(attribute_clauses(filters.as_object()).is_ok());
    }

    #[test]
    fn an_attribute_of_the_resource_by_its_whole_name_is_read_as_it_is() {
        let filters = json!({ "resource.host.name": [
            { "_type": "EqualTo", "value": "web-1" },
            { "_type": "StartsWith", "value": "web" },
        ] });
        assert_eq!(
            attribute_clauses(filters.as_object()).unwrap_or_default(),
            [
                "attributes['resource.host.name'] = 'web-1'",
                "arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8('resource.host.name') AND (v ILIKE 'web%'), mapKeys(attributes), mapValues(attributes))",
            ]
        );
        // A row without one reads as '', which no index holds.
        for none in [
            json!({ "tier": "" }),
            json!({ "tier": { "_type": "Includes", "value": ["", "gold"] } }),
        ] {
            let clauses = attribute_clauses(none.as_object()).unwrap_or_default();
            assert!(!clauses.concat().contains("indexHint"), "{clauses:?}");
        }
    }
}
