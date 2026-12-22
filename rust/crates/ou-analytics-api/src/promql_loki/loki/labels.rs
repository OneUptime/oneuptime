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

/// Detects Loki 3's normalized `detected_level` from OTel `severityNumber` (1..=24)
/// and/or `severityText` (`LogQLLabels.detectLogQLLevel`).
pub fn detect_logql_level(
    severity_number: Option<i64>,
    severity_text: Option<&str>,
) -> Option<&'static str> {
    if let Some(num) = severity_number {
        match num {
            1..=4 => return Some("trace"),
            5..=8 => return Some("debug"),
            9..=12 => return Some("info"),
            13..=16 => return Some("warn"),
            17..=20 => return Some("error"),
            21..=24 => return Some("fatal"),
            _ => {}
        }
    }
    let trimmed = severity_text.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let level = match lower.as_str() {
        "trace" => "trace",
        "debug" | "dbg" => "debug",
        "info" | "information" | "informational" | "notice" => "info",
        "warn" | "warning" => "warn",
        "error" | "err" => "error",
        "fatal" | "panic" => "fatal",
        "critical" | "crit" | "alert" | "emergency" | "emerg" => "critical",
        _ => "unknown",
    };
    Some(level)
}

/// Builds sanitized Loki 3 stream labels from ClickHouse `attributes`, `severityNumber`,
/// and `severityText` (`LogQLLabels.logQLLabelsOf`):
/// - `resource.*` attributes are applied first (with `resource.` stripped and sanitized);
/// - log-own attributes are applied second so they take precedence over resource attributes;
/// - `detected_level` is populated from `attributes['detected_level']` or normalized severity.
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
    if !labels.contains_key(LOGQL_DETECTED_LEVEL_LABEL) {
        if let Some(level) = detect_logql_level(severity_number, severity_text) {
            labels.insert(LOGQL_DETECTED_LEVEL_LABEL.to_string(), level.to_string());
        }
    }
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

/// ClickHouse SQL expression computing Loki 3's `detected_level` from `attributes['detected_level']`,
/// `severityNumber` (1..=24), and `severityText` (`LogQLClickhouseSource.DETECTED_LEVEL_SQL`).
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
if(trimBoth(coalesce(severityText, '')) != '', 'unknown', '')))";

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

/// Checks whether a label map satisfies a single `LabelMatcher` (using sanitized label names
/// and supporting legacy `level`/`severity` aliases when `detected_level` is present).
pub(in crate::promql_loki) fn matches_single_label(
    labels: &LabelMap,
    matcher: &LabelMatcher,
) -> bool {
    let norm_name = to_logql_label_name(&matcher.name);
    let is_level_alias = matches!(norm_name.as_str(), "detected_level" | "level" | "severity");
    let actual = labels
        .get(&norm_name)
        .or_else(|| {
            if is_level_alias {
                labels.get(LOGQL_DETECTED_LEVEL_LABEL)
            } else {
                None
            }
        })
        .map(String::as_str)
        .unwrap_or("");

    if is_level_alias && matches!(matcher.op, MatchOp::Eq | MatchOp::Neq) {
        let wanted_norm = detect_logql_level(None, Some(&matcher.value))
            .unwrap_or(&matcher.value)
            .to_ascii_lowercase();
        let actual_lower = actual.to_ascii_lowercase();
        let eq = actual_lower == wanted_norm || actual_lower == matcher.value.to_ascii_lowercase();
        return match matcher.op {
            MatchOp::Eq => eq,
            MatchOp::Neq => !eq,
            _ => false,
        };
    }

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

/// Appends one LogQL stream label matcher onto a parameterized ClickHouse `Statement`,
/// matching OTel dotted/`resource.*` attributes via `labelOfKeySql` and normalized levels
/// via `DETECTED_LEVEL_SQL`.
pub(in crate::promql_loki) fn append_logql_matcher_sql(
    stmt: &mut Statement,
    matcher: &LabelMatcher,
) {
    let norm_name = to_logql_label_name(&matcher.name);
    let is_level = matches!(norm_name.as_str(), "detected_level" | "level" | "severity");
    if is_level {
        let level_expr = if norm_name == LOGQL_DETECTED_LEVEL_LABEL {
            DETECTED_LEVEL_SQL.to_string()
        } else {
            let own_expr = label_value_sql(&norm_name);
            format!("if({own_expr} != '', lowerUTF8({own_expr}), {DETECTED_LEVEL_SQL})")
        };
        match matcher.op {
            MatchOp::Eq => {
                let wanted = detect_logql_level(None, Some(&matcher.value))
                    .unwrap_or(&matcher.value)
                    .to_ascii_lowercase();
                stmt.push_sql(" AND ");
                stmt.push_sql(&level_expr);
                stmt.push_sql(" = ");
                stmt.push_text_param(&wanted, ParamOptions::plain());
            }
            MatchOp::Neq => {
                let wanted = detect_logql_level(None, Some(&matcher.value))
                    .unwrap_or(&matcher.value)
                    .to_ascii_lowercase();
                stmt.push_sql(" AND ");
                stmt.push_sql(&level_expr);
                stmt.push_sql(" != ");
                stmt.push_text_param(&wanted, ParamOptions::plain());
            }
            MatchOp::RegexEq => {
                stmt.push_sql(" AND match(");
                stmt.push_sql(&level_expr);
                stmt.push_sql(", ");
                stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
                stmt.push_sql(")");
            }
            MatchOp::RegexNeq => {
                stmt.push_sql(" AND NOT match(");
                stmt.push_sql(&level_expr);
                stmt.push_sql(", ");
                stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
        return;
    }

    let key_sql = label_of_key_sql("k");
    let matches_empty = match matcher.op {
        MatchOp::Eq => matcher.value.is_empty(),
        MatchOp::RegexEq => simple_regex_full_match(&matcher.value, ""),
        MatchOp::Neq | MatchOp::RegexNeq => true,
    };

    if matches!(matcher.op, MatchOp::Eq | MatchOp::RegexEq) && !matches_empty {
        stmt.push_sql(" AND arrayExists((k, v) -> ");
        if matcher.op == MatchOp::Eq {
            stmt.push_sql("v = ");
            stmt.push_text_param(&matcher.value, ParamOptions::plain());
        } else {
            stmt.push_sql("match(v, ");
            stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
            stmt.push_sql(")");
        }
        stmt.push_sql(&format!(" AND {key_sql} = "));
        stmt.push_text_param(&norm_name, ParamOptions::plain());
        stmt.push_sql(", mapKeys(attributes), mapValues(attributes))");
    } else {
        let val_sql = label_value_sql(&norm_name);
        stmt.push_sql(" AND ");
        append_label_op_sql(stmt, &val_sql, matcher.op, &matcher.value);
    }
}
