//! A log line's error pattern (Node's `Utils/Telemetry/LogErrorPattern` and
//! `Server/Utils/Telemetry/LogErrorPatternSql`): every span of text that varies from line to
//! line - a timestamp, a uuid, a URL, an email, an IP, a long hex run, a number - rewritten to a
//! placeholder, and what remains is the pattern the lines share, as Logs Insights' Top errors
//! groups them.
//!
//! The rules are the one source of the rewrite: they are compiled into a nest of ClickHouse
//! `replaceRegexpAll` calls ([`push_pattern_expression`]), so the grouping happens in the
//! database over the whole window. Each rule's expression and replacement are the very strings
//! Node binds, in the syntax both JavaScript and RE2 accept, applied in order: timestamps
//! before the numbers that would shred them, URLs before the emails and IPs inside them, long
//! hex runs before numbers, and whitespace collapsed last - which also flattens a stack trace
//! onto one groupable line. No rule masks a quoted span: in JSON and logfmt the message itself
//! is one.
//!
//! A long line costs no more than a short one: a pattern is made of the beginning of its line
//! (`LOG_ERROR_PATTERN_SOURCE_LENGTH`), which each rule reads once. The URL rule has a form of
//! its own in ClickHouse for it (`URL_RULE_IN_CLICKHOUSE`).

use ou_db_ch::{ChParamType, ParamOptions, Statement};

/// One rule of the rewrite (`LogErrorPatternRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogErrorPatternRule {
    /// Its stable name.
    pub name: &'static str,
    /// The expression: every match is replaced.
    pub pattern: &'static str,
    /// The literal text put in its place.
    pub replacement: &'static str,
}

/// The rules, in the order they apply (`LOG_ERROR_PATTERN_RULES`).
pub const LOG_ERROR_PATTERN_RULES: [LogErrorPatternRule; 8] = [
    LogErrorPatternRule {
        name: "timestamp",
        pattern: r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})?",
        replacement: "<timestamp>",
    },
    LogErrorPatternRule {
        name: "uuid",
        pattern: "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
        replacement: "<uuid>",
    },
    LogErrorPatternRule {
        name: "url",
        pattern: r#"[a-zA-Z][a-zA-Z0-9+.-]*://[^\s"'<>]+"#,
        replacement: "<url>",
    },
    LogErrorPatternRule {
        name: "email",
        pattern: r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}",
        replacement: "<email>",
    },
    LogErrorPatternRule {
        name: "ip",
        pattern: r"\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}",
        replacement: "<ip>",
    },
    LogErrorPatternRule {
        name: "hex",
        pattern: r"\b[0-9a-fA-F]{16,}\b",
        replacement: "<hex>",
    },
    LogErrorPatternRule {
        name: "number",
        pattern: r"\d+(\.\d+)?",
        replacement: "<num>",
    },
    LogErrorPatternRule {
        name: "whitespace",
        pattern: r"\s+",
        replacement: " ",
    },
];

/// The `url` rule as ClickHouse gets it: its expression and what replaces a match. It is tried
/// only where a run of a scheme's characters starts, so it reads each character once, and puts
/// back what stood before the scheme: the addresses the rule as written finds, for any text.
const URL_RULE_IN_CLICKHOUSE: (&str, &str) = (
    r#"(^|[^a-zA-Z0-9+.-])([0-9+.-]*)[a-zA-Z][a-zA-Z0-9+.-]*://[^\s"'<>]+"#,
    r"\1\2<url>",
);

/// The longest pattern kept, in characters (`LOG_ERROR_PATTERN_MAX_LENGTH`): an exception type
/// and its first frames.
pub const LOG_ERROR_PATTERN_MAX_LENGTH: usize = 300;

/// How much of a line its pattern is made of, in characters: the first
/// [`LOG_ERROR_PATTERN_MAX_LENGTH`] of the pattern are kept, and a timestamp, an ID or an
/// address is far longer than its placeholder.
const LOG_ERROR_PATTERN_SOURCE_LENGTH: usize = 10_000;

/// A pattern's source column (`LOG_ERROR_PATTERN_SOURCE_EXPRESSION`).
pub const LOG_ERROR_PATTERN_SOURCE_EXPRESSION: &str = "ifNull(body, '')";

/// The most runs of a pattern its prefilter asks a body for
/// (`LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT`).
pub const LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT: usize = 8;

/// The shortest run it asks for: shorter ones are in most bodies, and would leave out none
/// (`LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH`).
pub const LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH: usize = 3;

/// `buildLogErrorPatternExpression`: the rules as one ClickHouse expression over the beginning
/// of the line's body, every expression and replacement a parameter.
pub fn push_pattern_expression(statement: &mut Statement) {
    statement.push_sql("trimBoth(substringUTF8(trimBoth(");
    statement.push_sql(&"replaceRegexpAll(".repeat(LOG_ERROR_PATTERN_RULES.len()));
    statement.push_sql("substringUTF8(");
    statement.push_sql(LOG_ERROR_PATTERN_SOURCE_EXPRESSION);
    statement.push_sql(", 1, ");
    statement.push_param(
        ChParamType::Int64,
        (LOG_ERROR_PATTERN_SOURCE_LENGTH * 1_000).to_string(),
    );
    statement.push_sql(")");
    for rule in &LOG_ERROR_PATTERN_RULES {
        let (pattern, replacement) = if rule.name == "url" && false {
            URL_RULE_IN_CLICKHOUSE
        } else {
            (rule.pattern, rule.replacement)
        };
        statement.push_sql(", ");
        statement.push_param(ChParamType::String, pattern);
        statement.push_sql(", ");
        statement.push_param(ChParamType::String, replacement);
        statement.push_sql(")");
    }
    statement.push_sql("), 1, ");
    statement.push_param(ChParamType::Int64, LOG_ERROR_PATTERN_MAX_LENGTH.to_string());
    statement.push_sql("))");
}

/// `clampLogErrorPattern`: a pattern cut to the code points the expression keeps, so an
/// oversized one pushes no huge constant into a query.
pub fn clamp_pattern(pattern: &str) -> String {
    pattern.chars().take(LOG_ERROR_PATTERN_MAX_LENGTH).collect()
}

/// A placeholder of the rules' shape (`PLACEHOLDER_TOKEN`, `<[a-z]+>`): its byte span, when
/// one starts at `start`.
fn placeholder_at(text: &str, start: usize) -> Option<usize> {
    let rest = text.get(start..)?;
    let mut characters = rest.char_indices();
    if characters.next() != Some((0, '<')) {
        return None;
    }
    for (index, character) in characters {
        // `+`: at least one letter between the brackets.
        if character == '>' && index > 1 {
            return Some(index + 1);
        }
        if !character.is_ascii_lowercase() {
            return None;
        }
    }
    None
}

/// `pattern.split(PLACEHOLDER_TOKEN)`: the text between placeholders.
fn segments(pattern: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < pattern.len() {
        if let Some(length) = placeholder_at(pattern, index) {
            found.push(&pattern[start..index]);
            index += length;
            start = index;
            continue;
        }
        index += pattern[index..].chars().next().map_or(1, char::len_utf8);
    }
    found.push(&pattern[start..]);
    found
}

/// JavaScript's whitespace, as `\s` reads it.
fn is_js_whitespace(character: char) -> bool {
    ou_config::js::is_whitespace(character)
}

/// `getErrorPatternLiteralRuns`: the text of a pattern every body grouped under it holds as
/// written - its runs between placeholders and spaces, the longest first, each once. A pattern
/// as long as the expression keeps may have been cut inside a placeholder, which no body holds:
/// its last run is left out.
pub fn literal_runs(pattern: &str) -> Vec<String> {
    let mut runs: Vec<&str> = Vec::new();
    for segment in segments(pattern) {
        runs.extend(
            segment
                .split(is_js_whitespace)
                .filter(|run| !run.is_empty()),
        );
    }
    // Counted in UTF-16 units, never fewer than the code points ClickHouse cuts by.
    if pattern.encode_utf16().count() >= LOG_ERROR_PATTERN_MAX_LENGTH {
        runs.pop();
    }
    let mut distinct: Vec<String> = Vec::new();
    for run in runs {
        if !distinct.iter().any(|kept| kept == run) {
            distinct.push(run.to_string());
        }
    }
    // A stable sort, as JavaScript's: equal lengths keep their order.
    distinct.sort_by_key(|run| std::cmp::Reverse(run.encode_utf16().count()));
    distinct
}

/// `buildLogErrorPatternPrefilter`: what a body must hold to be put through the rules for one
/// pattern - its own words, as every body of it holds them - or none when it has none long
/// enough to narrow anything.
pub fn push_pattern_prefilter(statement: &mut Statement, pattern: &str) -> bool {
    let runs: Vec<String> = literal_runs(pattern)
        .into_iter()
        .filter(|run| run.chars().count() >= LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH)
        .take(LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT)
        .collect();
    for (index, run) in runs.iter().enumerate() {
        if index > 0 {
            statement.push_sql(" AND ");
        }
        statement.push_sql("position(assumeNotNull(body), ");
        statement.push_text_param(run, ParamOptions::plain());
        statement.push_sql(") > 0");
    }
    !runs.is_empty()
}

/// `appendErrorPatternEquality`: ` AND <the pattern's words> AND <expression> = <pattern>`,
/// what reduces a window to one pattern's lines.
pub fn push_pattern_equality(statement: &mut Statement, pattern: &str) {
    let clamped = clamp_pattern(pattern);
    let mut prefilter = Statement::new();
    if push_pattern_prefilter(&mut prefilter, &clamped) {
        statement.push_sql(" AND ");
        statement.append(&prefilter);
    }
    statement.push_sql(" AND ");
    push_pattern_expression(statement);
    statement.push_sql(" = ");
    statement.push_text_param(&clamped, ParamOptions::plain());
}

/// `truncateErrorPattern`: a short, single-line label for a pattern, cut by characters with
/// "...".
pub fn truncate_pattern(pattern: &str, max_length: usize) -> String {
    let collapsed = pattern
        .split(is_js_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let length = collapsed.encode_utf16().count();
    if max_length == 0 || length <= max_length {
        return collapsed;
    }
    let cut = super::exception_text::slice_utf16(&collapsed, max_length);
    format!("{}...", cut.trim_matches(is_js_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rules_are_nodes_in_its_order() {
        let names: Vec<&str> = LOG_ERROR_PATTERN_RULES
            .iter()
            .map(|rule| rule.name)
            .collect();
        assert_eq!(
            names,
            [
                "timestamp",
                "uuid",
                "url",
                "email",
                "ip",
                "hex",
                "number",
                "whitespace"
            ]
        );
        // Plain replacements: neither engine substitutes anything in them.
        assert!(LOG_ERROR_PATTERN_RULES
            .iter()
            .all(|rule| !rule.replacement.contains('$') && !rule.replacement.contains('\\')));
    }

    #[test]
    fn the_expression_binds_every_rule_and_the_length() {
        let mut statement = Statement::from_sql("SELECT ");
        push_pattern_expression(&mut statement);
        let sql = statement.sql.clone();
        assert!(sql.starts_with("SELECT trimBoth(substringUTF8(trimBoth(replaceRegexpAll("));
        assert_eq!(sql.matches("replaceRegexpAll(").count(), 8);
        assert!(sql.contains(LOG_ERROR_PATTERN_SOURCE_EXPRESSION));
        assert_eq!(statement.params.len(), 1 + 8 * 2 + 1);
    }

    #[test]
    fn a_patterns_literal_runs_are_its_words_longest_first_each_once() {
        assert_eq!(
            literal_runs("connection to <ip>:<num> refused after <num> ms, connection"),
            ["connection", "refused", "after", "ms,", "to", ":"]
        );
        assert!(literal_runs("").is_empty());
        assert!(literal_runs("<num> <uuid>").is_empty());
        // A pattern the expression cut may end inside a placeholder: its last run goes.
        let long = format!("{} at <timest", "word ".repeat(60));
        assert!(!literal_runs(&long).contains(&"<timest".to_string()));
    }

    #[test]
    fn a_prefilter_asks_for_the_long_enough_runs_only() {
        let mut statement = Statement::new();
        assert!(push_pattern_prefilter(
            &mut statement,
            "payment <num> failed for order <uuid>"
        ));
        assert_eq!(statement.sql.matches("position(").count(), 4);
        let mut none = Statement::new();
        assert!(!push_pattern_prefilter(&mut none, "at <num> :"));
        assert_eq!(none.sql, "");
    }

    #[test]
    fn a_label_is_one_line_cut_with_an_ellipsis() {
        assert_eq!(truncate_pattern("a\n  b\tc", 10), "a b c");
        assert_eq!(truncate_pattern("abcdefghij", 4), "abcd...");
        assert_eq!(truncate_pattern("ab   cd", 3), "ab...");
        assert_eq!(truncate_pattern("abc", 0), "abc");
        assert_eq!(clamp_pattern(&"x".repeat(400)).len(), 300);
    }
}
