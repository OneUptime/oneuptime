//! Loki 3 / OpenTelemetry label sanitization, `detected_level` normalization,
//! and ClickHouse SQL helpers (`LogQLLabels.ts`, `LogQLClickhouseSource.ts`).

use super::super::*;

/// Standard Loki 3 detected level label name.
pub(in crate::promql_loki) const LOGQL_DETECTED_LEVEL_LABEL: &str = "detected_level";

/// Resource attribute prefix stripped when mapping OTel logs to Loki 3 labels.
const RESOURCE_PREFIX: &str = "resource.";

/// Converts a raw key into a valid LogQL/Loki label identifier (`LogQLLabels.toLogQLLabelName`):
/// replaces `[^a-zA-Z0-9_]` with `_` and prepends `_` if starting with an ASCII digit.
pub fn to_logql_label_name(raw: &str) -> String {
    let mut sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        sanitized.insert(0, '_');
    }
    sanitized
}

/// Maps an OpenTelemetry log attribute key to its Loki 3 label name
/// (`LogQLLabels.labelNameOfAttribute`), stripping a leading `resource.` prefix first.
pub fn label_name_of_attribute(key: &str) -> String {
    let stripped = key.strip_prefix(RESOURCE_PREFIX).unwrap_or(key);
    to_logql_label_name(stripped)
}

/// A log's level as Loki 3 detects it (`LogQLLabels.detectLogQLLevel`): from OpenTelemetry's
/// severity number (1 to 24), else from the word its severity is written in. A log whose severity
/// says neither, or that has none, is `unknown`.
pub fn detect_logql_level(
    severity_number: Option<i64>,
    severity_text: Option<&str>,
) -> &'static str {
    match severity_number {
        Some(1..=4) => return "trace",
        Some(5..=8) => return "debug",
        Some(9..=12) => return "info",
        Some(13..=16) => return "warn",
        Some(17..=20) => return "error",
        Some(21..=24) => return "fatal",
        _ => {}
    }
    let word = severity_text.unwrap_or("").trim().to_ascii_lowercase();
    match word.as_str() {
        "trace" => "trace",
        "debug" | "dbg" => "debug",
        "info" | "information" | "informational" | "notice" => "info",
        "warn" | "warning" => "warn",
        "error" | "err" => "error",
        "fatal" | "panic" => "fatal",
        "critical" | "crit" | "alert" | "emergency" | "emerg" => "critical",
        _ => "unknown",
    }
}

/// Builds sanitized Loki 3 stream labels from ClickHouse `attributes`, `severityNumber`,
/// and `severityText` (`LogQLLabels.logQLLabelsOf`):
/// - `resource.*` attributes are applied first (with `resource.` stripped and sanitized);
/// - log-own attributes are applied second so they take precedence over resource attributes;
/// - `detected_level` is the log's level, unless it was sent with a label of that name.
pub(in crate::promql_loki) fn logql_labels_of(
    attrs: Option<&Map<String, Value>>,
    severity_number: Option<i64>,
    severity_text: Option<&str>,
) -> LabelMap {
    let mut labels = LabelMap::new();
    if let Some(map) = attrs {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort_by(|a, b| {
            let a_res = a.starts_with(RESOURCE_PREFIX);
            let b_res = b.starts_with(RESOURCE_PREFIX);
            b_res.cmp(&a_res).then_with(|| a.cmp(b))
        });
        for key in keys {
            let Some(val) = map.get(key).and_then(Value::as_str) else {
                continue;
            };
            if val.is_empty() {
                continue;
            }
            let label = label_name_of_attribute(key);
            if !label.is_empty() {
                labels.insert(label, val.to_string());
            }
        }
    }
    labels
        .entry(LOGQL_DETECTED_LEVEL_LABEL.to_string())
        .or_insert_with(|| detect_logql_level(severity_number, severity_text).to_string());
    labels
}

/// Parses optional `severityNumber` from a ClickHouse JSON row.
pub(in crate::promql_loki) fn row_severity_number(row: &Value) -> Option<i64> {
    row.get("severityNumber").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    })
}

/// ClickHouse SQL expression turning an attribute key expression `key_expr` into its
/// sanitized Loki 3 label name (`LogQLClickhouseSource.labelOfKeySql`).
pub(in crate::promql_loki) fn label_of_key_sql(key_expr: &str) -> String {
    let stripped =
        format!("if(startsWith({key_expr}, 'resource.'), substring({key_expr}, 10), {key_expr})");
    let sanitized = format!("replaceRegexpAll({stripped}, '[^a-zA-Z0-9_]', '_')");
    format!("if(match({sanitized}, '^[0-9]'), concat('_', {sanitized}), {sanitized})")
}

/// A log's `detected_level` in SQL, as [`logql_labels_of`] works it out
/// (`LogQLClickhouseSource.DETECTED_LEVEL_SQL`).
pub(in crate::promql_loki) const DETECTED_LEVEL_SQL: &str = "\
if(mapContains(attributes, 'detected_level'), attributes['detected_level'], multiIf(\
coalesce(severityNumber, 0) BETWEEN 1 AND 4, 'trace', \
coalesce(severityNumber, 0) BETWEEN 5 AND 8, 'debug', \
coalesce(severityNumber, 0) BETWEEN 9 AND 12, 'info', \
coalesce(severityNumber, 0) BETWEEN 13 AND 16, 'warn', \
coalesce(severityNumber, 0) BETWEEN 17 AND 20, 'error', \
coalesce(severityNumber, 0) BETWEEN 21 AND 24, 'fatal', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('trace'), 'trace', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('debug', 'dbg'), 'debug', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('info', 'information', 'informational', 'notice'), 'info', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('warn', 'warning'), 'warn', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('error', 'err'), 'error', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('fatal', 'panic'), 'fatal', \
trimBoth(lowerUTF8(coalesce(severityText, ''))) IN ('critical', 'crit', 'alert', 'emergency', 'emerg'), 'critical', \
'unknown'))";

/// ClickHouse SQL expression yielding a label's effective value (log-own attribute first,
/// then `resource.*` attribute fallback; or `DETECTED_LEVEL_SQL` for `detected_level`).
pub(in crate::promql_loki) fn label_value_sql(label: &str) -> String {
    let norm = to_logql_label_name(label);
    if norm == LOGQL_DETECTED_LEVEL_LABEL {
        return DETECTED_LEVEL_SQL.to_string();
    }
    let quoted = ou_db_ch::quote_clickhouse_string(&norm);
    let key_sql = label_of_key_sql("k");
    let own = format!(
        "arrayElement(mapValues(attributes), indexOf(arrayMap(k -> if(startsWith(k, 'resource.'), '', {key_sql}), mapKeys(attributes)), {quoted}))"
    );
    let res = format!(
        "arrayElement(mapValues(attributes), indexOf(arrayMap(k -> if(startsWith(k, 'resource.'), {key_sql}, ''), mapKeys(attributes)), {quoted}))"
    );
    format!("if({own} != '', {own}, {res})")
}

/// Whether a log's labels satisfy one matcher. A value is compared as it is written, a level too:
/// `detected_level="audit"` finds the logs of that level and no log of an `unknown` one. Only
/// `detected_level` is the log's severity: `level` and `severity` are the attributes of that name,
/// as in Loki.
pub(in crate::promql_loki) fn matches_single_label(
    labels: &LabelMap,
    matcher: &LabelMatcher,
) -> bool {
    let norm_name = to_logql_label_name(&matcher.name);
    let actual = labels.get(&norm_name).map(String::as_str).unwrap_or("");
    match matcher.op {
        MatchOp::Eq => actual == matcher.value,
        MatchOp::Neq => actual != matcher.value,
        MatchOp::RegexEq => simple_regex_full_match(&matcher.value, actual),
        MatchOp::RegexNeq => !simple_regex_full_match(&matcher.value, actual),
    }
}

/// Checks whether a label map satisfies every matcher in a stream selector.
pub(in crate::promql_loki) fn matches_all_labels(
    labels: &LabelMap,
    matchers: &[LabelMatcher],
) -> bool {
    matchers.iter().all(|m| matches_single_label(labels, m))
}

/// Whether [`append_logql_matcher_sql`] looks for the value of a matcher in every attribute with
/// its label's name: `=` with a value, and `=~` with a pattern that needs one.
fn is_found_by_value(matcher: &LabelMatcher) -> bool {
    if to_logql_label_name(&matcher.name) == LOGQL_DETECTED_LEVEL_LABEL {
        return false;
    }
    match matcher.op {
        MatchOp::Eq => !matcher.value.is_empty(),
        MatchOp::RegexEq => !simple_regex_full_match(&matcher.value, ""),
        MatchOp::Neq | MatchOp::RegexNeq => false,
    }
}

/// Adds what [`matches_single_label`] checks of one matcher to a statement's `WHERE`: the log's
/// level for `detected_level`, its attributes for every other label.
pub(in crate::promql_loki) fn append_logql_matcher_sql(
    stmt: &mut Statement,
    matcher: &LabelMatcher,
) {
    let norm_name = to_logql_label_name(&matcher.name);
    if is_found_by_value(matcher) {
        stmt.push_sql(" AND arrayExists((k, v) -> ");
        if matcher.op == MatchOp::Eq {
            stmt.push_sql("v = ");
            stmt.push_text_param(&matcher.value, ParamOptions::plain());
        } else {
            stmt.push_sql("match(v, ");
            stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
            stmt.push_sql(")");
        }
        stmt.push_sql(&format!(" AND {} = ", label_of_key_sql("k")));
        stmt.push_text_param(&norm_name, ParamOptions::plain());
        stmt.push_sql(", mapKeys(attributes), mapValues(attributes))");
    } else {
        stmt.push_sql(" AND ");
        append_label_op_sql(
            stmt,
            &label_value_sql(&norm_name),
            matcher.op,
            &matcher.value,
        );
    }
}

/// Adds the rest of a matcher, for logs that are counted in ClickHouse and so not checked with
/// [`matches_all_labels`]: a log's own attribute hides its resource's of the same name, and it is
/// the value of the first that the matcher is about.
pub(super) fn append_label_value_matcher_sql(stmt: &mut Statement, matcher: &LabelMatcher) {
    if is_found_by_value(matcher) {
        stmt.push_sql(" AND ");
        let value = label_value_sql(&matcher.name);
        append_label_op_sql(stmt, &value, matcher.op, &matcher.value);
    }
}
