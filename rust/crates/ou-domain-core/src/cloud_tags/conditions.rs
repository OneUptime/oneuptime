//! "Carries the tag", as SQL (Node's `CloudTagConditions`): whether a cost's tags
//! (ClickHouse, `CloudCostV1.tags`, a map) or a resource's (PostgreSQL,
//! `CloudResource.cloudTags`, jsonb) hold a required tag in any spelling of its key with a
//! value it allows - what [`super::rules::find_allowed_value`] says in code, so a page's
//! coverage, the daily count and the watcher agree:
//!
//! - the key matched without case;
//! - an empty value is no value;
//! - an allowed value matched without case, a pattern as a LIKE that ignores case, its `*`
//!   and `?` as `%` and `_` and LIKE's own characters escaped.
//!
//! Every value is a bound parameter, never written into the text.

use super::rules::{is_pattern, to_like_pattern, Rule};
use ou_db_ch::{ParamOptions, Statement};
use ou_db_pg::{ParamBinder, SqlParam};
use ou_model_hooks::js;
use ou_model_hooks::required_tags::normalize_cloud_tag_key;
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::Postgres;

/// `splitAllowedValues`: a rule's allowed values apart - the exact ones in lower case, the
/// patterns as LIKEs.
pub fn split_allowed_values(rule: &Rule) -> (Vec<String>, Vec<String>) {
    let mut exact = Vec::new();
    let mut patterns = Vec::new();
    for raw in &rule.allowed_values {
        let value = js::trim(raw);
        if value.is_empty() {
            continue;
        }
        if is_pattern(value) {
            patterns.push(to_like_pattern(value));
        } else {
            exact.push(value.to_lowercase());
        }
    }
    (exact, patterns)
}

/// `getCostTagCondition`: ClickHouse - whether a cost's `tags` carry the rule's tag with a
/// value it allows.
pub fn cost_tag_condition(rule: &Rule) -> Statement {
    let (exact, patterns) = split_allowed_values(rule);
    let mut statement = Statement::from_sql("arrayExists((k, v) -> lowerUTF8(k) = ");
    statement.push_text_param(&normalize_cloud_tag_key(&rule.key), ParamOptions::plain());
    statement.push_sql(" AND trimBoth(v) != ''");
    if !exact.is_empty() || !patterns.is_empty() {
        statement.push_sql(" AND (");
        let mut is_first = true;
        if !exact.is_empty() {
            statement.push_sql("has(");
            statement.push_text_array_param(&exact, ParamOptions::plain());
            statement.push_sql(", lowerUTF8(trimBoth(v)))");
            is_first = false;
        }
        for pattern in &patterns {
            if !is_first {
                statement.push_sql(" OR ");
            }
            statement.push_sql("ilike(trimBoth(v), ");
            statement.push_text_param(pattern, ParamOptions::plain());
            statement.push_sql(")");
            is_first = false;
        }
        statement.push_sql(")");
    }
    statement.push_sql(", mapKeys(tags), mapValues(tags))");
    statement
}

/// `getCostAllTagsCondition`: ClickHouse - whether a cost carries every one of these rules'
/// tags (`1` for none).
pub fn cost_all_tags_condition(rules: &[Rule]) -> Statement {
    if rules.is_empty() {
        return Statement::from_sql("1");
    }
    let mut statement = Statement::from_sql("(");
    for (index, rule) in rules.iter().enumerate() {
        if index > 0 {
            statement.push_sql(" AND ");
        }
        statement.append(&cost_tag_condition(rule));
    }
    statement.push_sql(")");
    statement
}

/// `getResourceTagConditionSql`: PostgreSQL - whether a resource's tags (the jsonb column
/// named) carry the rule's tag with a value it allows; its parameters are bound in `params`.
pub fn resource_tag_condition(rule: &Rule, params: &mut ParamBinder, tags_column: &str) -> String {
    let (exact, patterns) = split_allowed_values(rule);
    let key = params.push(SqlParam::Text(normalize_cloud_tag_key(&rule.key)));
    // A tag's value as text: only a string is a value, as in code.
    let value = "(t.j #>> '{}')";
    let mut value_conditions = Vec::new();
    if !exact.is_empty() {
        let exact = params.push(SqlParam::TextArray(exact));
        value_conditions.push(format!("lower(btrim({value})) = ANY({exact}::text[])"));
    }
    if !patterns.is_empty() {
        let patterns = params.push(SqlParam::TextArray(patterns));
        value_conditions.push(format!("btrim({value}) ILIKE ANY({patterns}::text[])"));
    }
    let values = if value_conditions.is_empty() {
        String::new()
    } else {
        format!(" AND ({})", value_conditions.join(" OR "))
    };
    format!(
        "EXISTS (SELECT 1 FROM jsonb_each(CASE WHEN jsonb_typeof({tags_column}) = 'object' THEN {tags_column} ELSE '{{}}'::jsonb END) AS t(k, j) WHERE jsonb_typeof(t.j) = 'string' AND lower(t.k) = {key} AND btrim({value}) <> ''{values})"
    )
}

/// `getResourceAllTagsConditionSql`: PostgreSQL - whether a resource carries every one of
/// these rules' tags (`TRUE` for none).
pub fn resource_all_tags_condition(
    rules: &[Rule],
    params: &mut ParamBinder,
    tags_column: &str,
) -> String {
    if rules.is_empty() {
        return "TRUE".to_string();
    }
    let conditions: Vec<String> = rules
        .iter()
        .map(|rule| resource_tag_condition(rule, params, tags_column))
        .collect();
    format!("({})", conditions.join(" AND "))
}

/// The parameters bound to a query built here: text, uuids and lists of text.
pub fn bind<'q>(
    mut query: Query<'q, Postgres, PgArguments>,
    params: &'q [SqlParam],
) -> Query<'q, Postgres, PgArguments> {
    for param in params {
        query = match param {
            SqlParam::Text(text) => query.bind(text),
            SqlParam::Uuid(id) => query.bind(*id),
            SqlParam::TextArray(texts) => query.bind(texts),
            SqlParam::UuidArray(ids) => query.bind(ids),
            SqlParam::I64(number) => query.bind(*number),
            SqlParam::Bool(flag) => query.bind(*flag),
            SqlParam::F64(number) => query.bind(*number),
            SqlParam::Timestamp(at) => query.bind(*at),
            SqlParam::Json(value) => query.bind(sqlx::types::Json(value)),
            SqlParam::Bytes(bytes) => query.bind(bytes),
            SqlParam::Null => query.bind(None::<String>),
        };
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(key: &str, allowed: &[&str]) -> Rule {
        Rule {
            id: key.to_string(),
            key: key.to_string(),
            allowed_values: allowed.iter().map(|value| (*value).to_string()).collect(),
            cloud_account_id: None,
            description: None,
        }
    }

    #[test]
    fn a_cost_carries_a_tag_in_any_spelling_with_a_value_it_allows() {
        let condition = cost_tag_condition(&rule(" Team ", &["Payments", "prod-*", " "]));
        assert_eq!(
            condition.sql,
            "arrayExists((k, v) -> lowerUTF8(k) = {p0:String} AND trimBoth(v) != '' AND (has({p1:Array(String)}, lowerUTF8(trimBoth(v))) OR ilike(trimBoth(v), {p2:String})), mapKeys(tags), mapValues(tags))"
        );
        assert_eq!(condition.params.get("p0").map(String::as_str), Some("team"));
        assert_eq!(
            condition.params.get("p1").map(String::as_str),
            Some("['payments']")
        );
        assert_eq!(
            condition.params.get("p2").map(String::as_str),
            Some("prod-%")
        );
        assert_eq!(cost_all_tags_condition(&[]).sql, "1");
        let both = cost_all_tags_condition(&[rule("team", &[]), rule("env", &[])]);
        assert!(both.sql.starts_with("(arrayExists("), "{}", both.sql);
        assert!(both.sql.contains(") AND arrayExists("), "{}", both.sql);
    }

    #[test]
    fn a_resource_carries_a_tag_as_its_jsonb_says() {
        let mut params = ParamBinder::new();
        params.push(SqlParam::Text("first".to_string()));
        let condition =
            resource_tag_condition(&rule("team", &["a", "b*"]), &mut params, r#"r."cloudTags""#);
        assert!(condition.contains("lower(t.k) = $2"), "{condition}");
        assert!(condition.contains("= ANY($3::text[])"), "{condition}");
        assert!(condition.contains("ILIKE ANY($4::text[])"), "{condition}");
        assert!(
            condition.contains(r#"jsonb_typeof(r."cloudTags") = 'object'"#),
            "{condition}"
        );
        assert!(condition.contains("ELSE '{}'::jsonb END"), "{condition}");
        assert_eq!(resource_all_tags_condition(&[], &mut params, "c"), "TRUE");
        assert_eq!(params.into_params().len(), 4);
    }
}
