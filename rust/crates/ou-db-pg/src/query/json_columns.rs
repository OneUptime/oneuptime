//! Filters on the keys of a JSON column - `customFields` above all, whose keys are the names a
//! project gave its custom fields - as Node's `JSONColumnQuery` writes them.
//!
//! - A key is a bound parameter: the name of a custom field is a person's text, never SQL.
//! - A value is found whether it is stored by itself or in a list, so a dropdown that became a
//!   multi-select still finds its older records.
//! - A record without the key passes a filter that leaves something out: "Team is not Payments"
//!   holds the incidents that have no team.

use super::where_clause::{extract_wildcard_patterns, is_like_one_of};
use super::{
    escape_like_literal, glob_to_like_pattern, unwrap_typed_wire_scalar, ParamBinder, SqlParam,
    MAX_JSON_QUERY_KEYS, MAX_JSON_QUERY_KEY_LENGTH, MAX_JSON_QUERY_VALUES_PER_KEY,
    NUMERIC_TEXT_SQL_REGEX,
};
use crate::props::DbError;
use ou_wire::ObjectType;
use serde_json::{Map, Value};
use std::borrow::Cow;

/// How many times the condition on one key reads the column it is in, at most.
const READS_OF_A_KEY: usize = 4;

/// The keys a filter on a JSON column asks about. `None` for one on the column as a whole: null,
/// or an operator.
pub(super) fn keys_asked(filter: &Value) -> Option<Cow<'_, Map<String, Value>>> {
    match filter {
        Value::Object(keys) => match operator_of(filter) {
            None => Some(Cow::Borrowed(keys)),
            // "Is empty" asks for the columns that hold nothing, as a filter without keys does.
            Some(ObjectType::IsNull) => Some(Cow::Owned(Map::new())),
            Some(_) => None,
        },
        // The filter as JSON text. Text that is no JSON object names no key.
        Value::String(text) => Some(Cow::Owned(serde_json::from_str(text).unwrap_or_default())),
        _ => None,
    }
}

/// The records whose JSON column `column` holds what each of `keys` asks for.
pub(super) fn compile_json_keys(
    column: &str,
    keys: &Map<String, Value>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if keys.len() > MAX_JSON_QUERY_KEYS {
        return Err(DbError::BadData(format!(
            "A JSON column filter cannot carry more than {MAX_JSON_QUERY_KEYS} keys."
        )));
    }
    // What a filter sends once its last key is taken out: the column holds nothing.
    if keys.is_empty() {
        return Ok(format!("({column} IS NULL OR {column} = '{{}}')"));
    }
    for (name, asked) in keys {
        if name.contains('\0') || ou_wire::contains_nul(asked) {
            return Err(DbError::BadData(
                "A JSON column filter cannot contain a null byte.".to_string(),
            ));
        }
    }
    // Many keys are read from one copy of the column, and few where it is stored.
    let is_in_place = binder.reads_in_place(keys.len() * READS_OF_A_KEY);
    let unpacked = (!is_in_place).then(|| binder.next_alias("ju"));
    let read = match &unpacked {
        Some(unpacked) => format!("{unpacked}.c"),
        None => column.to_string(),
    };
    let mut conditions = Vec::with_capacity(keys.len());
    for (name, asked) in keys.iter().filter(|(name, _)| !name.is_empty()) {
        if name.encode_utf16().count() > MAX_JSON_QUERY_KEY_LENGTH {
            return Err(DbError::BadData(format!(
                "A JSON column filter key cannot be longer than {MAX_JSON_QUERY_KEY_LENGTH} characters."
            )));
        }
        let bound = binder.params().len();
        let name = binder.push(SqlParam::Text(name.clone()));
        let key = JsonKey {
            text: format!("({read} ->> CAST({name} AS TEXT))"),
            json: format!("({read} -> CAST({name} AS TEXT))"),
        };
        match key.condition(asked, binder)? {
            Some(condition) => conditions.push(condition),
            // Nothing names the key then.
            None => binder.take_back(bound),
        }
    }
    if conditions.is_empty() {
        return Ok("TRUE".to_string());
    }
    let all = conditions.join(" AND ");
    Ok(match unpacked {
        // With `OFFSET`, PostgreSQL does not put the expression back in the place of each read.
        Some(unpacked) => {
            format!("(SELECT {all} FROM (SELECT {column} #> '{{}}' AS c OFFSET 0) {unpacked})")
        }
        None => format!("({all})"),
    })
}

/// One key of a JSON column, read as text and as JSON: both are NULL where the column has no such
/// key.
struct JsonKey {
    text: String,
    json: String,
}

impl JsonKey {
    /// What `asked` asks of the key. `None` when it leaves out no record: a list of values with
    /// none picked.
    fn condition(
        &self,
        asked: &Value,
        binder: &mut ParamBinder,
    ) -> Result<Option<String>, DbError> {
        let value = asked.get("value").unwrap_or(&Value::Null);
        let condition = match operator_of(asked) {
            Some(ObjectType::IsNull) => self.is_empty(),
            Some(ObjectType::NotNull) => not(&self.is_empty()),
            Some(ObjectType::EqualTo) => self.is(value, binder)?,
            Some(ObjectType::EqualToOrNull) => {
                format!("({} OR {})", self.is(value, binder)?, self.is_empty())
            }
            Some(ObjectType::NotEqual | ObjectType::NotEqualOrNull) => {
                not(&self.is(value, binder)?)
            }
            Some(ObjectType::GreaterThan) => self.compares(">", value, binder)?,
            Some(ObjectType::GreaterThanOrEqual) => self.compares(">=", value, binder)?,
            Some(ObjectType::GreaterThanOrNull) => format!(
                "({} OR {})",
                self.compares(">=", value, binder)?,
                self.is_empty()
            ),
            Some(ObjectType::LessThan) => self.compares("<", value, binder)?,
            Some(ObjectType::LessThanOrEqual) => self.compares("<=", value, binder)?,
            Some(ObjectType::LessThanOrNull) => format!(
                "({} OR {})",
                self.compares("<=", value, binder)?,
                self.is_empty()
            ),
            Some(ObjectType::InBetween) => self.is_between(asked, binder)?,
            Some(ObjectType::Search) => self.is_like([format!("%{}%", literal(value)?)], binder)?,
            Some(ObjectType::NotContains) => {
                not(&self.is_like([format!("%{}%", literal(value)?)], binder)?)
            }
            Some(ObjectType::StartsWith) => {
                self.is_like([format!("{}%", literal(value)?)], binder)?
            }
            Some(ObjectType::EndsWith) => {
                self.is_like([format!("%{}", literal(value)?)], binder)?
            }
            Some(ObjectType::Wildcard) => self.is_like_any(asked, binder)?,
            Some(ObjectType::NotWildcard) => not(&self.is_like_any(asked, binder)?),
            Some(ObjectType::Includes) => return self.is_any(list_of(value)?, binder),
            Some(ObjectType::IncludesAll) => return self.is_all(list_of(value)?, binder),
            Some(ObjectType::IncludesNone | ObjectType::IncludesNoneOrNull) => {
                let any = self.is_any(list_of(value)?, binder)?;
                return Ok(any.map(|any| not(&any)));
            }
            Some(ObjectType::DateTime) => self.is(asked, binder)?,
            _ => match asked {
                Value::Null => self.is_empty(),
                Value::Array(values) => return self.is_any(values, binder),
                // An object, or a list, that has all of this one in it. As text it takes a small
                // part of the memory, in a read across projects once for each of them.
                Value::Object(_) => {
                    let part = binder.push(SqlParam::Text(asked.to_string()));
                    format!("({} @> CAST({part} AS JSONB))", self.json)
                }
                _ => self.is(asked, binder)?,
            },
        };
        Ok(Some(condition))
    }

    /// The key holds `value`, by itself or in a list.
    fn is(&self, value: &Value, binder: &mut ParamBinder) -> Result<String, DbError> {
        let value = scalar_of(value)?;
        let itself = binder.push(SqlParam::Text(text_of(&value)));
        let listed = binder.push(SqlParam::Json(Value::Array(vec![value])));
        Ok(format!(
            "({} = {itself} OR {} @> CAST({listed} AS JSONB))",
            self.text, self.json
        ))
    }

    /// The key holds any of `values`. `None` for no value at all.
    fn is_any(
        &self,
        values: &[Value],
        binder: &mut ParamBinder,
    ) -> Result<Option<String>, DbError> {
        Ok(match scalars_of(values)?.as_slice() {
            [] => None,
            [value] => Some(self.is(value, binder)?),
            several => {
                let each = several.iter().map(text_of).collect();
                let itself = binder.push(SqlParam::TextArray(each));
                let each = several
                    .iter()
                    .map(|value| Value::Array(vec![value.clone()]));
                let listed = binder.push(SqlParam::JsonArray(each.collect()));
                Some(format!(
                    "({} = ANY({itself}) OR {} @> ANY({listed}))",
                    self.text, self.json
                ))
            }
        })
    }

    /// The key holds all of `values`: a list with each of them in it, or a value that is each of
    /// them. `None` for no value at all.
    fn is_all(
        &self,
        values: &[Value],
        binder: &mut ParamBinder,
    ) -> Result<Option<String>, DbError> {
        Ok(match scalars_of(values)?.as_slice() {
            [] => None,
            [value] => Some(self.is(value, binder)?),
            several => {
                let each = several.iter().map(text_of).collect();
                let itself = binder.push(SqlParam::TextArray(each));
                let listed = binder.push(SqlParam::Json(Value::Array(several.to_vec())));
                Some(format!(
                    "({} = ALL({itself}) OR {} @> CAST({listed} AS JSONB))",
                    self.text, self.json
                ))
            }
        })
    }

    /// The key holds nothing: it is missing, null, an empty text, or the empty list a multi-select
    /// leaves behind.
    fn is_empty(&self) -> String {
        format!(r#"({0} IS NULL OR {0} IN ('null', '""', '[]'))"#, self.json)
    }

    /// The key's text matches one of `patterns`, or for a list the text of one of its values. (Node
    /// has only the JSON of the whole list, of which no value is the start or the end.)
    fn is_like(
        &self,
        patterns: impl IntoIterator<Item = String>,
        binder: &mut ParamBinder,
    ) -> Result<String, DbError> {
        // The whole value and the entries of a list are looked through one after the other.
        let patterns = patterns
            .into_iter()
            .map(|pattern| binder.push_pattern(pattern, 2))
            .collect::<Result<Vec<_>, _>>()?;
        let item = binder.next_alias("je");
        let Self { text, json } = self;
        let itself = is_like_one_of(text, &patterns);
        let listed = is_like_one_of(&format!("{item}.v"), &patterns);
        Ok(format!(
            "({itself} OR (jsonb_typeof({json}) = 'array' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text({json}) {item}(v) WHERE {listed})))"
        ))
    }

    /// The key's text matches one of the globs of `asked`.
    fn is_like_any(&self, asked: &Value, binder: &mut ParamBinder) -> Result<String, DbError> {
        let mut globs = match asked {
            Value::Object(operator) => extract_wildcard_patterns(operator)?,
            _ => Vec::new(),
        };
        if globs.is_empty() {
            globs.push(String::new());
        }
        self.is_like(globs.iter().map(|glob| glob_to_like_pattern(glob)), binder)
    }

    /// The key beside a bound, as numbers when the bound is one and else as text: dates are kept
    /// as ISO 8601, whose order as text is their order in time.
    fn compares(
        &self,
        operator: &str,
        bound: &Value,
        binder: &mut ParamBinder,
    ) -> Result<String, DbError> {
        let bound = scalar_of(bound)?;
        Ok(match number_of(&bound) {
            Some(number) => self.compares_number(operator, number, binder),
            None => self.compares_text(operator, text_of(&bound), binder),
        })
    }

    /// The key within a range, as numbers only when both of its ends are.
    fn is_between(&self, range: &Value, binder: &mut ParamBinder) -> Result<String, DbError> {
        let start = scalar_of(range.get("startValue").unwrap_or(&Value::Null))?;
        let end = scalar_of(range.get("endValue").unwrap_or(&Value::Null))?;
        let until = match range.get("includesEnd") {
            Some(Value::Bool(false)) => "<",
            _ => "<=",
        };
        let (from, to) = match (number_of(&start), number_of(&end)) {
            (Some(start), Some(end)) => (
                self.compares_number(">=", start, binder),
                self.compares_number(until, end, binder),
            ),
            _ => (
                self.compares_text(">=", text_of(&start), binder),
                self.compares_text(until, text_of(&end), binder),
            ),
        };
        Ok(format!("({from} AND {to})"))
    }

    /// The key's number beside `number`. A CASE keeps a text that is no number out of the cast,
    /// which would refuse the whole read.
    fn compares_number(&self, operator: &str, number: f64, binder: &mut ParamBinder) -> String {
        // As text: a double reaches `numeric` with 15 digits only.
        let number = binder.push(SqlParam::Text(number.to_string()));
        let text = &self.text;
        format!(
            "((CASE WHEN {text} ~ '{NUMERIC_TEXT_SQL_REGEX}' THEN CAST({text} AS NUMERIC) END) {operator} CAST({number} AS NUMERIC))"
        )
    }

    fn compares_text(&self, operator: &str, bound: String, binder: &mut ParamBinder) -> String {
        let bound = binder.push(SqlParam::Text(bound));
        format!("({} {operator} {bound})", self.text)
    }
}

/// Every record `condition` is not true of, those it cannot tell about among them: compared with a
/// key that is missing, a value is neither equal nor different.
fn not(condition: &str) -> String {
    format!("({condition} IS NOT TRUE)")
}

fn operator_of(asked: &Value) -> Option<ObjectType> {
    ObjectType::parse(asked.get("_type")?.as_str()?)
}

/// The values of a list operator. One that names no list has none.
fn list_of(value: &Value) -> Result<&[Value], DbError> {
    match value {
        Value::Array(values) => Ok(values),
        Value::Null => Ok(&[]),
        _ => Err(DbError::BadData(
            "Includes operator requires an array.".to_string(),
        )),
    }
}

/// The values of a list operator, each as [`scalar_of`] has it.
fn scalars_of(values: &[Value]) -> Result<Vec<Value>, DbError> {
    if values.len() > MAX_JSON_QUERY_VALUES_PER_KEY {
        return Err(DbError::BadData(format!(
            "A JSON column filter cannot match against more than {MAX_JSON_QUERY_VALUES_PER_KEY} values at once."
        )));
    }
    values.iter().map(scalar_of).collect()
}

/// `value` as the text, number or boolean a key is compared with: what a typed value holds, and an
/// empty text for no value.
fn scalar_of(value: &Value) -> Result<Value, DbError> {
    Ok(match unwrap_typed_wire_scalar(value)? {
        Value::Null => Value::String(String::new()),
        nested @ (Value::Array(_) | Value::Object(_)) => Value::String(nested.to_string()),
        scalar => scalar,
    })
}

/// A scalar as `->>` writes it. A whole number has no fraction, however it was sent.
pub(super) fn text_of(scalar: &Value) -> String {
    match scalar {
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(whole) if number.is_f64() && whole.fract() == 0.0 => format!("{whole:.0}"),
            _ => number.to_string(),
        },
        other => other.to_string(),
    }
}

fn number_of(scalar: &Value) -> Option<f64> {
    match scalar {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
    .filter(|number: &f64| number.is_finite())
}

/// `value`'s text without the white space around it, matched as it is.
fn literal(value: &Value) -> Result<String, DbError> {
    Ok(escape_like_literal(text_of(&scalar_of(value)?).trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The condition a filter by keys puts on the column `c`, and what it binds.
    fn compiled(filter: Value) -> Result<(String, Vec<SqlParam>), DbError> {
        let keys = keys_asked(&filter)
            .ok_or_else(|| DbError::BadData("a filter on the whole column".to_string()))?;
        let mut binder = ParamBinder::new();
        let sql = compile_json_keys("c", &keys, &mut binder)?;
        Ok((sql, binder.into_params()))
    }

    fn refused(message: &str) -> Result<(String, Vec<SqlParam>), DbError> {
        Err(DbError::BadData(message.to_string()))
    }

    #[test]
    fn the_name_of_a_custom_field_is_never_sql() -> TestResult {
        let name = "Team' OR TRUE --";
        let (sql, params) = compiled(json!({ name: "Payments" }))?;
        assert_eq!(
            sql,
            "(((c ->> CAST($1 AS TEXT)) = $2 OR (c -> CAST($1 AS TEXT)) @> CAST($3 AS JSONB)))"
        );
        assert_eq!(
            params,
            vec![
                SqlParam::Text(name.to_string()),
                SqlParam::Text("Payments".to_string()),
                SqlParam::Json(json!(["Payments"])),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_filter_that_names_no_key_asks_for_the_columns_that_hold_nothing() -> TestResult {
        for filter in [
            json!({}),
            json!({"_type": "IsNull"}),
            json!("{}"),
            json!("null"),
            json!("no JSON {"),
        ] {
            let (sql, params) = compiled(filter.clone())?;
            assert_eq!(sql, "(c IS NULL OR c = '{}')", "{filter}");
            assert!(params.is_empty(), "{filter}");
        }
        // The filter as text is the filter it holds, and a custom field may be called anything.
        assert_eq!(
            compiled(json!(r#"{"Team": "Billing"}"#))?,
            compiled(json!({"Team": "Billing"}))?
        );
        let (_, params) = compiled(json!({"_type": "Billing"}))?;
        assert_eq!(params.first(), Some(&SqlParam::Text("_type".to_string())));
        // A condition on the column as a whole.
        for filter in [
            json!(null),
            json!({"_type": "NotNull"}),
            json!({"_type": "EqualTo", "value": {"Team": "Billing"}}),
            json!({"_type": "Search", "value": "Billing"}),
            json!(["Billing"]),
            json!(5),
        ] {
            assert_eq!(keys_asked(&filter), None, "{filter}");
        }
        Ok(())
    }

    /// In a read across projects, each of them asks for the object, and holds it until it has run.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_object_asked_for_takes_no_more_memory_than_its_text() -> TestResult {
        let owner = json!({"Owner": {"kind": "team"}});
        let (sql, params) = compiled(owner)?;
        assert_eq!(sql, "(((c -> CAST($1 AS TEXT)) @> CAST($2 AS JSONB)))");
        let text = |text: &str| SqlParam::Text(text.to_string());
        assert_eq!(params, vec![text("Owner"), text(r#"{"kind":"team"}"#)]);

        // A filter may come as text itself, which counts as one value of the request.
        let teams = vec![r#"{"":0}"#; 14_000].join(",");
        let filter = json!(format!(r#"{{"Owner":{{"teams":[{teams}]}}}}"#));
        let before = ou_testkit::most_memory_kb()?;
        let of_projects = (0..42).map(|_| compiled(filter.clone()));
        let of_projects = of_projects.collect::<Result<Vec<_>, _>>()?;
        let taken = ou_testkit::most_memory_kb()? - before;
        assert_eq!(of_projects.len(), 42);
        assert!(taken < 50_000, "{taken} kB");
        Ok(())
    }

    #[test]
    fn a_condition_with_nothing_picked_leaves_out_no_record() -> TestResult {
        for condition in [
            json!([]),
            json!({"_type": "Includes", "value": []}),
            json!({"_type": "Includes"}),
            json!({"_type": "IncludesAll", "value": []}),
            json!({"_type": "IncludesNone", "value": []}),
            json!({"_type": "IncludesNoneOrNull", "value": []}),
        ] {
            let asked = compiled(json!({"Team": condition}))?;
            assert_eq!(asked, ("TRUE".to_string(), vec![]), "{condition}");
        }
        assert_eq!(compiled(json!({"": "Payments"}))?.0, "TRUE");
        let (sql, params) = compiled(json!({"Region": [], "Team": {"_type": "IsNull"}}))?;
        assert_eq!(
            sql,
            r#"(((c -> CAST($1 AS TEXT)) IS NULL OR (c -> CAST($1 AS TEXT)) IN ('null', '""', '[]')))"#
        );
        assert_eq!(params, vec![SqlParam::Text("Team".to_string())]);
        Ok(())
    }

    /// However many values a key is compared with, and however many keys: PostgreSQL unpacks the
    /// whole column for each read of it.
    #[test]
    fn a_column_is_read_a_few_times_at_most() -> TestResult {
        let text = |text: &str| SqlParam::Text(text.to_string());
        let texts = |texts: &[&str]| {
            SqlParam::TextArray(texts.iter().map(|text| (*text).to_string()).collect())
        };
        let team = |operator: &str, value: Value| {
            compiled(json!({ "Team": { "_type": operator, "value": value } }))
        };
        let (sql, params) = team("IncludesNone", json!(["Payments", 5]))?;
        assert_eq!(
            sql,
            "((((c ->> CAST($1 AS TEXT)) = ANY($2) OR (c -> CAST($1 AS TEXT)) @> ANY($3)) IS NOT TRUE))"
        );
        let each = SqlParam::JsonArray(vec![json!(["Payments"]), json!([5])]);
        assert_eq!(params, [text("Team"), texts(&["Payments", "5"]), each]);
        let (sql, params) = team("IncludesAll", json!(["Payments", 5]))?;
        assert_eq!(
            sql,
            "(((c ->> CAST($1 AS TEXT)) = ALL($2) OR (c -> CAST($1 AS TEXT)) @> CAST($3 AS JSONB)))"
        );
        let all = SqlParam::Json(json!(["Payments", 5]));
        assert_eq!(params, [text("Team"), texts(&["Payments", "5"]), all]);
        let (sql, params) = team("Wildcard", json!(["Pay*", "*ing"]))?;
        assert_eq!(
            sql,
            "((LOWER((c ->> CAST($1 AS TEXT))) LIKE ANY(ARRAY[LOWER($2), LOWER($3)]) OR (jsonb_typeof((c -> CAST($1 AS TEXT))) = 'array' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text((c -> CAST($1 AS TEXT))) je1(v) WHERE LOWER(je1.v) LIKE ANY(ARRAY[LOWER($2), LOWER($3)])))))"
        );
        assert_eq!(params, [text("Team"), text("Pay%"), text("%ing")]);

        // Many keys are read from one copy.
        for (keys, in_place) in [(8, true), (9, false), (50, false)] {
            let filter: Map<String, Value> = (0..keys)
                .map(|at| (format!("Field {at}"), json!("x")))
                .collect();
            let (sql, _) = compiled(Value::Object(filter))?;
            let copied = "FROM (SELECT c #> '{}' AS c OFFSET 0) ju1)";
            assert_eq!(sql.ends_with(copied), !in_place, "{sql}");
            assert_eq!(sql.contains("(c -> "), in_place, "{sql}");
        }
        Ok(())
    }

    #[test]
    fn a_filter_keeps_to_its_limits() -> TestResult {
        let keys = |count: usize| -> Value {
            (0..count)
                .map(|at| (format!("Field {at}"), json!("x")))
                .collect::<Map<String, Value>>()
                .into()
        };
        compiled(keys(50))?;
        assert_eq!(
            compiled(keys(51)),
            refused("A JSON column filter cannot carry more than 50 keys.")
        );
        // Counted in characters, not in bytes.
        compiled(json!({"\u{652f}".repeat(500): "x"}))?;
        assert_eq!(
            compiled(json!({"\u{652f}".repeat(501): "x"})),
            refused("A JSON column filter key cannot be longer than 500 characters.")
        );
        for operator in [
            "",
            "Includes",
            "IncludesAll",
            "IncludesNone",
            "IncludesNoneOrNull",
        ] {
            let any_of = |count: usize| match operator {
                "" => json!({"Team": vec!["x"; count]}),
                _ => json!({"Team": {"_type": operator, "value": vec!["x"; count]}}),
            };
            compiled(any_of(200))?;
            assert_eq!(
                compiled(any_of(201)),
                refused("A JSON column filter cannot match against more than 200 values at once."),
                "{operator}"
            );
        }
        assert_eq!(
            compiled(json!({"Team": {"_type": "Includes", "value": "Payments"}})),
            refused("Includes operator requires an array.")
        );
        // The text looked for, which is compared with the value and with the entries of a list,
        // and that of several keys together.
        let search =
            |characters: usize| json!({"_type": "Search", "value": "a".repeat(characters)});
        let too_much = || {
            refused("A query can look for at most 8192 characters in all, counted for each column it looks in. Search for a shorter text, or for fewer at once.")
        };
        compiled(json!({"Team": search(4094)}))?;
        assert_eq!(compiled(json!({"Team": search(4095)})), too_much());
        compiled(json!({"Region": search(2046), "Team": search(2046)}))?;
        assert_eq!(
            compiled(json!({"Region": search(2046), "Team": search(2047)})),
            too_much()
        );
        Ok(())
    }

    #[test]
    fn a_value_is_compared_as_a_number_only_when_it_is_one() -> TestResult {
        for (bound, number) in [
            (json!(10), Some("10")),
            (json!(2.5), Some("2.5")),
            (json!(" 10 "), Some("10")),
            (json!("1e3"), Some("1000")),
            (json!("2026-08-17T00:00:00.000Z"), None),
            (json!("Infinity"), None),
            (json!(""), None),
            (json!(true), None),
        ] {
            let (sql, params) = compiled(json!({"Score": {"_type": "LessThan", "value": bound}}))?;
            assert_eq!(sql.contains("AS NUMERIC"), number.is_some(), "{bound}");
            if let Some(number) = number {
                assert_eq!(params.last(), Some(&SqlParam::Text(number.to_string())));
            }
        }
        // A range is one of numbers only when both of its ends are.
        let range = json!({"_type": "InBetween", "startValue": 1, "endValue": "Z"});
        let (sql, _) = compiled(json!({"Score": range}))?;
        assert_eq!(
            sql,
            "((((c ->> CAST($1 AS TEXT)) >= $2) AND ((c ->> CAST($1 AS TEXT)) <= $3)))"
        );
        Ok(())
    }
}
