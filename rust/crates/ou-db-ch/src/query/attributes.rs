use super::*;

// ============================================================================
// AttributeKeyPrefilter & AttributeFilterStatement
// ============================================================================

/// `indexHint(hasAny(attributeKeys, [...]))` — prunes granules via
/// `idx_attribute_keys` bloom filter without decompressing key arrays per row.
pub fn granules_with_any_attribute_key(keys: &[String]) -> Statement {
    let mut stmt = Statement::from_sql("indexHint(hasAny(attributeKeys, ");
    stmt.push_text_array_param(keys, ParamOptions::plain());
    stmt.push_sql("))");
    stmt
}

/// `indexHint(hasAny(attributeKeys, [key])) AND mapContains(attributes, key)`.
pub fn rows_with_attribute(key: &str) -> Statement {
    let mut stmt = granules_with_any_attribute_key(&[key.to_string()]);
    stmt.push_sql(" AND mapContains(attributes, ");
    stmt.push_text_param(key, ParamOptions::plain());
    stmt.push_sql(")");
    stmt
}

/// `has(mapValues(attributes), v)` or `hasAny(mapValues(attributes), [...])` —
/// bloom prefilter over `idx_attribute_values` before case-insensitive `arrayExists`.
pub fn attribute_values_present(values: &[String]) -> Result<Statement, ClickHouseError> {
    if values.is_empty() {
        return Err(ClickHouseError::BadQuery(
            "An attribute value filter needs at least one value".to_string(),
        ));
    }
    let opts = if any_kept_out_of_plan(values) {
        ParamOptions::read_by_index()
    } else {
        ParamOptions::plain()
    };
    let mut stmt = Statement::new();
    if values.len() == 1 {
        stmt.push_sql("has(mapValues(attributes), ");
        stmt.push_text_param(&values[0], opts);
        stmt.push_sql(")");
    } else {
        stmt.push_sql("hasAny(mapValues(attributes), ");
        stmt.push_text_array_param(values, opts);
        stmt.push_sql(")");
    }
    Ok(stmt)
}

/// Normalizes a raw attribute filter JSON value to a `{ "_type": ..., "value": ... }`
/// operator matching `AttributeFilterStatement.toAttributeOperator`.
pub fn to_attribute_operator(value: &Value) -> Value {
    match value {
        Value::Array(items) => serde_json::json!({ "_type": "Includes", "value": items }),
        Value::Object(_) => value.clone(),
        Value::String(s) if s.is_empty() => serde_json::json!({ "_type": "IsNull" }),
        other => serde_json::json!({ "_type": "EqualTo", "value": other }),
    }
}

/// The refusal of an attribute filter value that is a list or a map where
/// `AttributeFilterStatement.ts` (`requirePrimitive`) wants one value.
fn invalid_attribute_value(attribute_key: &str) -> ClickHouseError {
    ClickHouseError::BadQuery(format!(
        "Invalid value in the attribute filter for \"{attribute_key}\""
    ))
}

/// The text of an attribute filter's value as `AttributeFilterStatement.ts`
/// reads it (`requirePrimitive`, then `String()`): nothing is '', and a list
/// or a map, tagged scalars included, is refused.
fn attribute_text(value: &Value, attribute_key: &str) -> Result<String, ClickHouseError> {
    match value {
        Value::Array(_) | Value::Object(_) => Err(invalid_attribute_value(attribute_key)),
        other => wire_value_to_string(other),
    }
}

/// The values of an "is any of" attribute filter, each read as
/// `attribute_text` reads one; a value that is not a list holds none
/// (`membershipValues`).
fn attribute_values(value: &Value, attribute_key: &str) -> Result<Vec<String>, ClickHouseError> {
    value.as_array().map_or(Ok(Vec::new()), |items| {
        items
            .iter()
            .map(|item| attribute_text(item, attribute_key))
            .collect()
    })
}

/// The globs of a Wildcard attribute filter: each of its list, or its one
/// value, read as `attribute_text` reads one, blanks left out (`globTexts`).
fn attribute_globs(value: &Value, attribute_key: &str) -> Result<Vec<String>, ClickHouseError> {
    let entries = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    let mut globs = Vec::with_capacity(entries.len());
    for entry in entries {
        let glob = attribute_text(entry, attribute_key)?;
        if !glob.is_empty() {
            globs.push(glob);
        }
    }
    Ok(globs)
}

/// The threshold of a numeric attribute filter as `numeric` reads it in
/// `AttributeFilterStatement.ts`: `Number()` of the value, so `true` is 1, a
/// text of white space 0 and `"0x1F"` 31; refused when nothing, blank or not
/// a finite number.
fn attribute_threshold(value: &Value, attribute_key: &str) -> Result<f64, ClickHouseError> {
    let threshold = match value {
        Value::Array(_) | Value::Object(_) => return Err(invalid_attribute_value(attribute_key)),
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(js_number(text)),
        Value::Number(number) => number.as_f64(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
    };
    threshold.filter(|t| t.is_finite()).ok_or_else(|| {
        ClickHouseError::BadQuery(format!(
            "The attribute filter for \"{attribute_key}\" needs a numeric value"
        ))
    })
}

/// `Number(text)` in JavaScript: the white space around it is ignored, so a
/// blank is 0; `0x`, `0o` and `0b` literals are integers and `Infinity` is
/// infinite; any other text that is not a decimal literal is NaN.
fn js_number(text: &str) -> f64 {
    let text = text.trim_matches(is_js_white_space);
    if text.is_empty() {
        return 0.0;
    }
    let radix_literal = [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ]
    .into_iter()
    .find_map(|(prefix, radix)| text.strip_prefix(prefix).map(|digits| (digits, radix)));
    if let Some((digits, radix)) = radix_literal {
        return js_digits_in_radix(digits, radix);
    }
    let unsigned = text.strip_prefix(|c| c == '+' || c == '-').unwrap_or(text);
    if unsigned == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // Rust reads `inf` and `nan` too; JavaScript reads no letter but an exponent's.
    if unsigned
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// The integer `digits` write in `radix`, as `Number("0x…")` reads it; NaN
/// for no digit or a digit the radix has not.
fn js_digits_in_radix(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .chars()
        .try_fold(0.0_f64, |total, c| {
            c.to_digit(radix)
                .map(|d| total * f64::from(radix) + f64::from(d))
        })
        .unwrap_or(f64::NAN)
}

/// White space as JavaScript's `Number()` and `trim()` read it.
fn is_js_white_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Compiles one serialized attribute filter operator into a case-insensitive
/// `arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8({k}) AND ..., mapKeys(attributes), mapValues(attributes))`
/// predicate with `idx_attribute_values` bloom prefilter (`AttributeFilterStatement.ts`).
pub fn append_attribute_operator_filter(
    statement: &mut Statement,
    attribute_key: &str,
    operator: &Value,
) -> Result<(), ClickHouseError> {
    let Some(op_obj) = operator.as_object() else {
        return Err(ClickHouseError::BadQuery(format!(
            "Unsupported attribute filter for \"{attribute_key}\""
        )));
    };
    let op_type = op_obj.get("_type").and_then(Value::as_str).unwrap_or("");
    let raw_value = op_obj.get("value").unwrap_or(&Value::Null);

    let build_matches = |predicate: Statement| -> Statement {
        let mut s = Statement::from_sql("arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(");
        s.push_text_param(attribute_key, ParamOptions::plain());
        s.push_sql(") AND ");
        s.append(&predicate);
        s.push_sql(", mapKeys(attributes), mapValues(attributes))");
        s
    };

    let has_non_empty = || -> Statement { build_matches(Statement::from_sql("v != ''")) };

    match op_type {
        "EqualTo" => {
            let text = attribute_text(raw_value, attribute_key)?;
            if text.is_empty() {
                statement.push_sql(" AND NOT ");
                statement.append(&has_non_empty());
            } else {
                let prefilter = attribute_values_present(std::slice::from_ref(&text))?;
                let mut pred = Statement::from_sql("v = ");
                pred.push_text_param(
                    &text,
                    if is_kept_out_of_plan(&text) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    },
                );
                statement.push_sql(" AND ");
                statement.append(&prefilter);
                statement.push_sql(" AND ");
                statement.append(&build_matches(pred));
            }
        }
        "NotEqual" => {
            let text = attribute_text(raw_value, attribute_key)?;
            if text.is_empty() {
                statement.push_sql(" AND ");
                statement.append(&has_non_empty());
            } else {
                let mut pred = Statement::from_sql("v = ");
                pred.push_text_param(
                    &text,
                    if is_kept_out_of_plan(&text) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    },
                );
                statement.push_sql(" AND NOT ");
                statement.append(&build_matches(pred));
            }
        }
        "Search" | "NotContains" | "StartsWith" | "EndsWith" => {
            let text = attribute_text(raw_value, attribute_key)?;
            let escaped = escape_ilike_pattern(&text);
            let pattern = match op_type {
                "StartsWith" => format!("{escaped}%"),
                "EndsWith" => format!("%{escaped}"),
                _ => format!("%{escaped}%"),
            };
            let opts = if is_kept_out_of_plan(&text) || is_kept_out_of_plan(&pattern) {
                ParamOptions::keep_out_of_plan()
            } else {
                ParamOptions::plain()
            };
            let mut pred = Statement::from_sql("v ILIKE ");
            pred.push_text_param(&pattern, opts);
            if op_type == "NotContains" {
                statement.push_sql(" AND NOT ");
            } else {
                statement.push_sql(" AND ");
            }
            statement.append(&build_matches(pred));
        }
        "Wildcard" | "NotWildcard" => {
            let globs = attribute_globs(raw_value, attribute_key)?;
            if globs.is_empty() {
                return Ok(());
            }
            if globs.len() > MAX_WILDCARD_PATTERNS {
                return Err(ClickHouseError::BadQuery(format!(
                    "The attribute filter for \"{attribute_key}\" has more than {MAX_WILDCARD_PATTERNS} patterns"
                )));
            }
            let keep = any_kept_out_of_plan(&globs);
            let patterns: Vec<String> = globs.iter().map(|g| glob_to_like_pattern(g)).collect();
            let mut disj = Statement::from_sql("(");
            for (idx, pat) in patterns.iter().enumerate() {
                if idx > 0 {
                    disj.push_sql(" OR ");
                }
                disj.push_sql("v ILIKE ");
                let opts = if keep || is_kept_out_of_plan(pat) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                disj.push_text_param(pat, opts);
            }
            disj.push_sql(")");
            if op_type == "NotWildcard" {
                statement.push_sql(" AND NOT ");
            } else {
                statement.push_sql(" AND ");
            }
            statement.append(&build_matches(disj));
        }
        "GreaterThan" | "GreaterThanOrEqual" | "LessThan" | "LessThanOrEqual" => {
            let cmp = match op_type {
                "GreaterThan" => ">",
                "GreaterThanOrEqual" => ">=",
                "LessThan" => "<",
                _ => "<=",
            };
            let threshold = attribute_threshold(raw_value, attribute_key)?;
            let mut pred = Statement::from_sql(format!("toFloat64OrNull(v) {cmp} "));
            pred.push_param(ChParamType::Double, threshold.to_string());
            statement.push_sql(" AND ");
            statement.append(&build_matches(pred));
        }
        "IsNull" => {
            statement.push_sql(" AND NOT ");
            statement.append(&has_non_empty());
        }
        "NotNull" => {
            statement.push_sql(" AND ");
            statement.append(&has_non_empty());
        }
        "Includes" | "IncludesNone" => {
            let values = attribute_values(raw_value, attribute_key)?;
            if values.is_empty() {
                return Ok(());
            }
            let mut pred = Statement::from_sql("v IN (");
            pred.push_text_in_list(&values, any_kept_out_of_plan(&values));
            pred.push_sql(")");
            let m = build_matches(pred);
            if op_type == "IncludesNone" {
                statement.push_sql(" AND NOT ");
                statement.append(&m);
            } else {
                let prefilter = attribute_values_present(&values)?;
                statement.push_sql(" AND ");
                statement.append(&prefilter);
                statement.push_sql(" AND ");
                statement.append(&m);
            }
        }
        _ => {
            return Err(ClickHouseError::BadQuery(format!(
                "Unsupported attribute filter for \"{attribute_key}\""
            )));
        }
    }
    Ok(())
}

/// Compiles an entire map of request attribute filters into AND-ed predicates
/// after validating every key with `validate_key`.
pub fn append_attribute_filters<F>(
    statement: &mut Statement,
    attributes: &Map<String, Value>,
    mut validate_key: F,
) -> Result<(), ClickHouseError>
where
    F: FnMut(&str) -> Result<(), ClickHouseError>,
{
    for (key, value) in attributes {
        validate_key(key)?;
        let op = to_attribute_operator(value);
        append_attribute_operator_filter(statement, key, &op)?;
    }
    Ok(())
}

/// The globs of a Wildcard filter on a column or a map key, as Node's
/// `Wildcard.fromJSON` reads them: each entry of a list as its text (nothing
/// is ''), or the one value, '' when it is nothing, `false` or 0. A blank glob
/// is kept: it matches a blank value.
pub(super) fn extract_glob_texts(raw: &Value) -> Result<Vec<String>, ClickHouseError> {
    match raw {
        Value::Array(entries) => entries.iter().map(wire_value_to_string).collect(),
        Value::Null | Value::Bool(false) => Ok(vec![String::new()]),
        Value::Number(n) if n.as_f64() == Some(0.0) => Ok(vec![String::new()]),
        other => Ok(vec![wire_value_to_string(other)?]),
    }
}

pub(super) fn extract_string_list(raw: &Value) -> Result<Vec<String>, ClickHouseError> {
    let Some(arr) = raw.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        out.push(wire_value_to_string(entry)?);
    }
    Ok(out)
}

// ============================================================================
// Schema-IR-Driven StatementGenerator
// ============================================================================

/// How much of a column name a refused sort quotes back (`MAX_QUOTED_LENGTH`
/// in `SortValidator.ts`).
pub(super) const MAX_QUOTED_SORT_COLUMN_CHARS: usize = 60;

/// An aggregate as [`StatementGenerator::to_grouped_statement`] writes it: a value of each time
/// bucket and group of the rows a source gives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AggregateShape<'a> {
    /// What is asked: the groups, the order and how many rows.
    pub(crate) req: &'a AggregateRequest,
    /// The length of a bucket.
    pub(crate) interval: AggregationInterval,
    /// The value, over the source's columns.
    pub(crate) value: &'a str,
    /// The `FROM` clause, filters and all, with each attribute key's value as
    /// [`push_attribute_group_values`] names it.
    pub(crate) source: &'a Statement,
    /// Whether a read of the top groups ranks them by the column itself, rather than by the
    /// values of their buckets: every aggregation of the same rows then keeps the same groups, so
    /// a count read beside an average is of the series the average shows.
    pub(crate) ranks_by_column: bool,
}

/// What an aggregate groups by beside time: its columns, then its attribute keys' values.
pub(super) fn group_terms(req: &AggregateRequest) -> Vec<String> {
    let values = (0..req.group_by_attribute_keys.len()).map(|idx| format!("__attr_grp_{idx}"));
    req.group_by.iter().cloned().chain(values).collect()
}

/// Each attribute key's value of a row, out of its map `map`, as `__attr_grp_<i>`; with a sample
/// asked for, the whole map and the row's time too
/// (`MetricService.appendAttributeGroupExtractionColumns`).
pub(crate) fn push_attribute_group_values(stmt: &mut Statement, req: &AggregateRequest, map: &str) {
    if req.group_by_attribute_keys.is_empty() {
        return;
    }
    for (idx, key) in req.group_by_attribute_keys.iter().enumerate() {
        stmt.push_sql(&format!(", {map}["));
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql(&format!("] AS __attr_grp_{idx}"));
    }
    if req.include_sample_attributes {
        stmt.push_sql(&format!(
            ", {map} AS __sample_attrs, {} AS __sample_time",
            req.aggregation_timestamp_column_name
        ));
    }
}

/// The attribute keys with the group's values, as the row's `attributes`; with a sample asked
/// for, over the whole map of the group's newest data point
/// (`MetricService.appendAttributeGroupMapColumn`).
pub(super) fn push_attribute_group_map(stmt: &mut Statement, req: &AggregateRequest) {
    if req.group_by_attribute_keys.is_empty() {
        return;
    }
    let (opening, closing) = match req.include_sample_attributes {
        true => (
            ", mapUpdate(argMax(__sample_attrs, __sample_time), map(",
            ")) AS attributes",
        ),
        false => (", map(", ") AS attributes"),
    };
    stmt.push_sql(opening);
    for (idx, key) in req.group_by_attribute_keys.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql(&format!(", __attr_grp_{idx}"));
    }
    stmt.push_sql(closing);
}

/// The top groups of an aggregate and how many groups there are in all (`__total_groups`), in one
/// read of the table (`MetricService.buildSinglePassTopKStatement`): the groups are ranked over
/// the whole window, and counted before they are trimmed. Its order and its limit are the
/// caller's to add.
pub(super) fn top_groups_statement(
    shape: AggregateShape<'_>,
    top_k: TopKConfig,
) -> Result<Statement, ClickHouseError> {
    let AggregateShape {
        req,
        interval,
        value,
        source,
        ranks_by_column,
    } = shape;
    let agg_col = req.aggregate_column_name.as_str();
    let ts_col = req.aggregation_timestamp_column_name.as_str();
    let rank_by = top_k.rank_by.as_sql();
    let terms = group_terms(req);
    let groups = terms.join(", ");
    let ties = terms
        .iter()
        .map(|term| format!("{term} ASC NULLS LAST"))
        .collect::<Vec<_>>()
        .join(", ");
    let listed = |columns: &[String]| -> String {
        columns.iter().map(|column| format!(", {column}")).collect()
    };
    let map = (!req.group_by_attribute_keys.is_empty()).then(|| "attributes".to_string());
    let answered: Vec<String> = req.group_by.iter().cloned().chain(map.clone()).collect();
    let answered = listed(&answered);

    if interval.is_total() {
        let mut stmt = Statement::from_sql(format!(
            "SELECT __agg_value AS {agg_col}, __agg_time AS {ts_col}{answered}, __total_groups FROM (SELECT {value} AS __agg_value, min({ts_col}) AS __agg_time{}",
            listed(&req.group_by)
        ));
        push_attribute_group_map(&mut stmt, req);
        let score = match ranks_by_column {
            true => {
                stmt.push_sql(&format!(", {rank_by}({agg_col}) AS __group_score"));
                "__group_score"
            }
            false => "__agg_value",
        };
        stmt.push_sql(", count() OVER () AS __total_groups");
        stmt.append(source);
        stmt.push_sql(&format!(
            " GROUP BY {groups} ORDER BY {score} DESC NULLS LAST, {ties} LIMIT "
        ));
        stmt.push_param(ChParamType::Int32, top_k.count.to_string());
        stmt.push_sql(")");
        return Ok(stmt);
    }

    let over_group = format!("OVER (PARTITION BY {groups})");
    // What a bucket adds to its group's score, and the score.
    let (ranked, score) = match (ranks_by_column, top_k.rank_by) {
        (true, TopKRankBy::Max) => (
            format!(", max({agg_col}) AS __rank_val"),
            format!("max(__rank_val) {over_group}"),
        ),
        (true, TopKRankBy::Avg) => (
            format!(
                ", ifNull(sum(toFloat64({agg_col})), 0) AS __rank_sum, count({agg_col}) AS __rank_cnt"
            ),
            format!(
                "sum(__rank_sum) {over_group} / nullIf(sum(__rank_cnt) {over_group}, 0)"
            ),
        ),
        (false, _) => (
            String::new(),
            format!("{rank_by}(__agg_value) {over_group}"),
        ),
    };
    let carried: Vec<String> = terms.iter().cloned().chain(map).collect();
    let carried = listed(&carried);
    let mut stmt = Statement::from_sql(format!(
        "SELECT __agg_value AS {agg_col}, __agg_time AS {ts_col}{answered}, __total_groups FROM (\
         SELECT __agg_value, __agg_time{answered}, __group_rank, max(__group_rank) OVER () AS __total_groups FROM (\
         SELECT __agg_value, __agg_time{answered}, dense_rank() OVER (ORDER BY __group_score DESC NULLS LAST, {ties}) AS __group_rank FROM (\
         SELECT __agg_value, __agg_time{carried}, {score} AS __group_score FROM (\
         SELECT {value} AS __agg_value, "
    ));
    stmt.append(&build_bucket_timestamp_select_statement(
        interval,
        ts_col,
        "__agg_time",
        req.timezone.as_deref(),
    )?);
    stmt.push_sql(&listed(&terms));
    push_attribute_group_map(&mut stmt, req);
    stmt.push_sql(&ranked);
    stmt.append(source);
    stmt.push_sql(&format!(
        " GROUP BY __agg_time, {groups})))) WHERE __group_rank <= "
    ));
    stmt.push_param(ChParamType::Int32, top_k.count.to_string());
    Ok(stmt)
}

/// A moment to the whole second, as `createdAt` keeps when a row arrived (`floorToSecond`).
pub(super) fn floor_to_second(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp(), 0).unwrap_or(at)
}
