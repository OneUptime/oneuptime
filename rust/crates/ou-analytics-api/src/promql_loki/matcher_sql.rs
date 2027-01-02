//! What ClickHouse checks of a selector's matchers before it sends a point.
//!
//! [`SelectorTest`] reads every matcher again on the labels a point has, so a check here only has
//! to keep every point the selector does. One sent for nothing is dropped; one left out would be
//! missing from the answer.

use ou_db_ch::{ParamOptions, Statement};

use super::label_matchers::{anchor_promql_regex, CompiledMatcher, SelectorTest};
use super::metric_names::is_label_of_ignored_attribute;
use super::MatchOp;

/// Adds one matcher's check of `value_sql`, which holds a label's value, empty when there is none.
pub(in crate::promql_loki) fn append_label_op_sql(
    stmt: &mut Statement,
    value_sql: &str,
    op: MatchOp,
    value: &str,
) {
    append_label_op(stmt, &Statement::from_sql(value_sql), op, value);
}

fn append_label_op(stmt: &mut Statement, label_value: &Statement, op: MatchOp, value: &str) {
    match op {
        MatchOp::Eq | MatchOp::Neq => {
            stmt.append(label_value);
            stmt.push_sql(if op == MatchOp::Eq { " = " } else { " != " });
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::RegexEq | MatchOp::RegexNeq => {
            stmt.push_sql(if op == MatchOp::RegexEq {
                "match("
            } else {
                "NOT match("
            });
            stmt.append(label_value);
            stmt.push_sql(", ");
            stmt.push_regex_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
    }
}

/// The attributes `job` and `instance` are read from: the one of that name, else the resource's.
fn keys_of_label(label: &str) -> String {
    match label {
        "job" => "job|resource[.]service[.]name|resource[.]service[.]namespace".to_string(),
        "instance" => "instance|resource[.]service[.]instance[.]id".to_string(),
        // An underscore stands for any character a label cannot hold.
        _ => label.replace('_', "[^a-zA-Z0-9]"),
    }
}

/// A pattern of the attribute keys any of `labels` is read from.
pub(in crate::promql_loki) fn keys_of_labels<'a>(labels: impl Iterator<Item = &'a str>) -> String {
    let keys: Vec<String> = labels.map(keys_of_label).collect();
    anchor_promql_regex(&keys.join("|"))
}

/// The value of a label that never joins those of several attributes, empty when it is not there:
/// `job`, `instance`, and any label with no underscore in it, which only the attribute of that very
/// name makes. None for any other label.
pub(in crate::promql_loki) fn single_value_of_label(
    label: &str,
    attributes: &str,
) -> Option<Statement> {
    let resource = |key: &str| format!("{attributes}['resource.{key}']");
    let from_the_resource = match label {
        "job" => {
            let (name, namespace) = (resource("service.name"), resource("service.namespace"));
            format!(
                "if({name} != '' AND {namespace} != '', concat({namespace}, '/', {name}), {name})"
            )
        }
        "instance" => resource("service.instance.id"),
        _ if label.contains('_') => return None,
        _ => {
            let mut value = Statement::from_sql(format!("{attributes}["));
            value.push_text_param(label, ParamOptions::plain());
            value.push_sql("]");
            return Some(value);
        }
    };
    let own = format!("{attributes}['{label}']");
    Some(Statement::from_sql(format!(
        "if({own} != '', {own}, {from_the_resource})"
    )))
}

/// The attributes [`single_value_of_label`] reads, for a label it has a value of.
pub(in crate::promql_loki) fn keys_of_single_value(label: &str) -> Option<Vec<String>> {
    let keys = match label {
        "job" => vec!["job", "resource.service.name", "resource.service.namespace"],
        "instance" => vec!["instance", "resource.service.instance.id"],
        _ if label.contains('_') => return None,
        _ => vec![label],
    };
    Some(keys.into_iter().map(ToString::to_string).collect())
}

/// What a row holds under each of `keys`, a row for each. Empty where it has none.
pub(in crate::promql_loki) fn values_of_keys(keys: &[String], attributes: &str) -> Statement {
    let mut values = Statement::from_sql("arrayJoin([");
    for (place, key) in keys.iter().enumerate() {
        values.push_sql(if place > 0 { ", " } else { "" });
        values.push_sql(&format!("{attributes}["));
        values.push_text_param(key, ParamOptions::plain());
        values.push_sql("]");
    }
    values.push_sql("])");
    values
}

/// Adds `<function>((k, v) -> <v is not empty, passes, and is of the label>, keys, values)`.
fn append_over_attributes(
    stmt: &mut Statement,
    function: &str,
    label: &str,
    passes: Option<&Statement>,
    attributes: &str,
) {
    stmt.push_sql(&format!("{function}((k, v) -> v != ''"));
    if let Some(passes) = passes {
        stmt.push_sql(" AND ");
        stmt.append(passes);
    }
    stmt.push_sql(" AND match(k, ");
    stmt.push_regex_param(
        &keys_of_labels(std::iter::once(label)),
        ParamOptions::plain(),
    );
    stmt.push_sql(&format!(
        "), mapKeys({attributes}), mapValues({attributes}))"
    ));
}

/// Adds a matcher of a label that several attributes can make, their values joined with `;`: then
/// none of them tells what the label holds.
fn append_joined_matcher(stmt: &mut Statement, matcher: &CompiledMatcher, attributes: &str) {
    let (label, value) = (matcher.label.as_str(), matcher.value.as_str());
    let any = |stmt: &mut Statement, passes: Option<&Statement>| {
        append_over_attributes(stmt, "arrayExists", label, passes, attributes);
    };
    let or_several = |stmt: &mut Statement| {
        stmt.push_sql(" OR ");
        append_over_attributes(stmt, "arrayCount", label, None, attributes);
        stmt.push_sql(" > 1");
    };
    let mut is_value = Statement::new();
    let is_text = matches!(matcher.op, MatchOp::Eq | MatchOp::Neq);
    let positive = if is_text {
        MatchOp::Eq
    } else {
        MatchOp::RegexEq
    };
    append_label_op_sql(&mut is_value, "v", positive, value);

    match (matcher.op, matcher.accepts_none()) {
        // `=~".*"` keeps what has the label and what has not.
        (MatchOp::RegexEq, true) => {}
        // `=""`
        (MatchOp::Eq, true) => {
            stmt.push_sql(" AND NOT ");
            any(stmt, None);
        }
        // `!=""` and `!~".*"`
        (MatchOp::Neq | MatchOp::RegexNeq, false) => {
            stmt.push_sql(" AND ");
            any(stmt, None);
        }
        (MatchOp::Eq, false) if !value.contains(';') => {
            // Which rows hold the value at all is told without reading a key.
            stmt.push_sql(&format!(" AND has(mapValues({attributes}), "));
            stmt.push_text_param(value, ParamOptions::plain());
            stmt.push_sql(") AND ");
            any(stmt, Some(&is_value));
        }
        (MatchOp::Eq | MatchOp::RegexEq, false) => {
            stmt.push_sql(" AND (");
            any(stmt, Some(&is_value));
            or_several(stmt);
            stmt.push_sql(")");
        }
        (MatchOp::Neq | MatchOp::RegexNeq, true) => {
            stmt.push_sql(" AND (NOT ");
            any(stmt, Some(&is_value));
            or_several(stmt);
            stmt.push_sql(")");
        }
    }
}

/// Adds what `test` asks of the labels of a point to a statement's `WHERE`, patterns last: those
/// take the longest. `attributes` is the column its attributes are in.
pub(in crate::promql_loki) fn append_label_matchers(
    stmt: &mut Statement,
    test: &SelectorTest,
    attributes: &str,
) {
    let mut matchers: Vec<&CompiledMatcher> = test.of_labels().collect();
    matchers.sort_by_key(|matcher| matcher.op.is_regex());
    for matcher in matchers {
        let label = matcher.label.as_str();
        // A histogram's and a summary's points make these: no attribute holds them.
        if matches!(label, "le" | "quantile") || is_label_of_ignored_attribute(label) {
            continue;
        }
        match single_value_of_label(label, attributes) {
            Some(value) => {
                stmt.push_sql(" AND ");
                append_label_op(stmt, &value, matcher.op, &matcher.value);
            }
            None => append_joined_matcher(stmt, matcher, attributes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::{LabelMatcher, VectorSelector};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What is asked of the points of `up{<label><op>"<value>"}`, its parameters written out.
    fn asked(label: &str, op: MatchOp, value: &str) -> Result<String, String> {
        let test = SelectorTest::of(&VectorSelector {
            metric_name: Some("up".to_string()),
            matchers: vec![LabelMatcher {
                name: label.to_string(),
                op,
                value: value.to_string(),
            }],
            offset_ms: 0,
        })?;
        let mut stmt = Statement::new();
        append_label_matchers(&mut stmt, &test, "attributes");
        let mut sql = stmt.sql.clone();
        for (name, value) in &stmt.params {
            sql = sql.replace(&format!("{{{name}:String}}"), &format!("'{value}'"));
        }
        Ok(sql)
    }

    /// The regular expression `pattern` as ClickHouse is asked it.
    fn regex(pattern: &str) -> String {
        format!("if(match('', '{pattern}'), '{pattern}', '{pattern}')")
    }

    #[test]
    fn a_label_one_attribute_makes_is_compared_as_it_is() -> TestResult {
        assert_eq!(
            asked("code", MatchOp::Eq, "200")?,
            " AND attributes['code'] = '200'"
        );
        assert_eq!(
            asked("code", MatchOp::RegexNeq, "5..")?,
            format!(
                " AND NOT match(attributes['code'], {})",
                regex(r"(?s)\A(?:5..)\z")
            )
        );
        assert_eq!(
            asked("instance", MatchOp::Neq, "a")?,
            " AND if(attributes['instance'] != '', attributes['instance'], \
             attributes['resource.service.instance.id']) != 'a'"
        );
        Ok(())
    }

    #[test]
    fn what_a_points_own_labels_must_be_is_not_asked_of_its_attributes() -> TestResult {
        for label in ["le", "quantile", "__name__", "scope_attributes"] {
            assert_eq!(asked(label, MatchOp::Eq, "0.5")?, "", "{label}");
        }
        Ok(())
    }

    #[test]
    fn a_label_several_attributes_may_make_keeps_the_points_that_join_them() -> TestResult {
        let keys = regex(r"(?s)\A(?:http[^a-zA-Z0-9]route)\z");
        let of = |test: &str| {
            format!(
                "((k, v) -> v != ''{test} AND match(k, {keys}), \
                 mapKeys(attributes), mapValues(attributes))"
            )
        };
        let several = format!("arrayCount{} > 1", of(""));
        let any = |test: &str| format!("arrayExists{}", of(test));
        let is_a = any(" AND v = '/a'");
        let matches_a = any(&format!(" AND match(v, {})", regex(r"(?s)\A(?:/a|/b)\z")));
        for (op, value, expected) in [
            (
                MatchOp::Eq,
                "/a",
                format!(" AND has(mapValues(attributes), '/a') AND {is_a}"),
            ),
            (
                MatchOp::Eq,
                "/a;/b",
                format!(" AND ({} OR {several})", any(" AND v = '/a;/b'")),
            ),
            (MatchOp::Eq, "", format!(" AND NOT {}", any(""))),
            (MatchOp::Neq, "", format!(" AND {}", any(""))),
            (
                MatchOp::Neq,
                "/a",
                format!(" AND (NOT {is_a} OR {several})"),
            ),
            (
                MatchOp::RegexEq,
                "/a|/b",
                format!(" AND ({matches_a} OR {several})"),
            ),
            (MatchOp::RegexEq, ".*", String::new()),
            (
                MatchOp::RegexNeq,
                "/a|/b",
                format!(" AND (NOT {matches_a} OR {several})"),
            ),
            (MatchOp::RegexNeq, ".*", format!(" AND {}", any(""))),
        ] {
            assert_eq!(asked("http_route", op, value)?, expected, "{op:?} {value}");
        }
        Ok(())
    }

    #[test]
    fn patterns_are_asked_after_what_a_label_is() -> TestResult {
        let matcher = |name: &str, op, value: &str| LabelMatcher {
            name: name.to_string(),
            op,
            value: value.to_string(),
        };
        let test = SelectorTest::of(&VectorSelector {
            metric_name: Some("up".to_string()),
            matchers: vec![
                matcher("code", MatchOp::RegexNeq, "5.."),
                matcher("zone", MatchOp::Eq, "a"),
            ],
            offset_ms: 0,
        })?;
        let mut stmt = Statement::new();
        append_label_matchers(&mut stmt, &test, "attributes");
        let place_of = |part: &str| stmt.sql.find(part).ok_or(format!("{part}: {}", stmt.sql));
        assert!(place_of("] = ")? < place_of("match(")?);
        Ok(())
    }

    #[test]
    fn the_attributes_a_label_is_read_from_are_told_by_one_pattern() {
        assert_eq!(
            keys_of_labels(["http_route", "code", "job"].into_iter()),
            r"(?s)\A(?:http[^a-zA-Z0-9]route|code|job|resource[.]service[.]name|resource[.]service[.]namespace)\z"
        );
        // No label: no attribute.
        assert_eq!(keys_of_labels(std::iter::empty()), r"(?s)\A(?:)\z");
    }
}
