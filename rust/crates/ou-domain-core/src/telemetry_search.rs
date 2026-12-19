//! The telemetry explorers' search grammar (Node's `TelemetrySearchQuery`): a search read
//! into tokens - free text, `field:value` and `@attribute:value` - each value read into what it
//! means: a glob, a list, a comparison, a leading `-`. The one Rust copy of it, read by the
//! SLOs' request filters and metric searches (`ou_domain_platform::slo_request_filter`
//! re-exports it), the telemetry field readers, the security hunts and the moves off retired
//! cloud metrics ([`crate::retired_cloud_metrics`]).

use ou_model_hooks::js;
use serde_json::{json, Value};

/// What a search token is (`SearchTokenType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTokenType {
    /// Words that are no filter.
    FreeText,
    /// `field:value`.
    Field,
    /// `@attribute:value`.
    Attribute,
}

/// What a value compares by (`SearchValueOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchValueOperator {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Wildcard,
    NotWildcard,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
    In,
    NotIn,
    Exists,
    NotExists,
}

impl SearchValueOperator {
    /// The exact opposite (`negateOperator`): a leading `-` composes with every operator.
    /// `StartsWith` and `EndsWith` are never read off a search, and stay as they are.
    pub const fn negated(self) -> Self {
        match self {
            Self::Equals => Self::NotEquals,
            Self::NotEquals => Self::Equals,
            Self::Contains => Self::NotContains,
            Self::NotContains => Self::Contains,
            Self::Wildcard => Self::NotWildcard,
            Self::NotWildcard => Self::Wildcard,
            Self::In => Self::NotIn,
            Self::NotIn => Self::In,
            Self::Exists => Self::NotExists,
            Self::NotExists => Self::Exists,
            Self::GreaterThan => Self::LessThanOrEqual,
            Self::GreaterThanOrEqual => Self::LessThan,
            Self::LessThan => Self::GreaterThanOrEqual,
            Self::LessThanOrEqual => Self::GreaterThan,
            Self::StartsWith => Self::StartsWith,
            Self::EndsWith => Self::EndsWith,
        }
    }
}

/// What a value means (`SearchValuePredicate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchValuePredicate {
    /// How it compares.
    pub operator: SearchValueOperator,
    /// The one literal it compares against: a glob as typed, escapes intact, and anything
    /// else with its escapes resolved; empty for `Exists` and `NotExists`.
    pub value: String,
    /// A list's entries (`In`, `NotIn`) or globs (`Wildcard`, `NotWildcard`).
    pub values: Vec<String>,
}

/// One token of a search (`SearchToken`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchToken {
    /// What it is.
    pub token_type: SearchTokenType,
    /// The field's or the attribute's key, as typed; empty for free text.
    pub key: String,
    /// What its value means, already negated for a leading `-`.
    pub predicate: SearchValuePredicate,
    /// Whether it opened with `-`.
    pub negated: bool,
    /// The token as typed.
    pub raw: String,
}

/// `value` without one layer of surrounding double quotes (`stripQuotes`).
pub fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return &value[1..value.len() - 1];
    }
    value
}

/// Whether `value` holds a wildcard (`*`, `?`) no backslash escapes (`hasWildcard`).
pub fn has_wildcard(value: &str) -> bool {
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '*' | '?' => return true,
            _ => {}
        }
    }
    false
}

/// `value` with its escapes resolved: the literal text meant (`unescapeWildcards`).
pub fn unescape_wildcards(value: &str) -> String {
    let mut literal = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                literal.push(escaped);
                continue;
            }
        }
        literal.push(c);
    }
    literal
}

/// A search split into its tokens (`tokenizeSearchQuery`): at each space outside quotes and
/// brackets, escapes kept as typed. A space after `field:` or `@attribute:` is taken into the
/// token - the next word is its value - but only for a field among `known_field_keys`
/// (lowercased), so prose such as "note: check this" stays prose.
pub fn tokenize_search_query(raw: &str, known_field_keys: &[&str]) -> Vec<String> {
    let is_awaiting_value = |current: &str| {
        let Some(prefix) = current.strip_suffix(':') else {
            return false;
        };
        let prefix = prefix.strip_prefix('-').unwrap_or(prefix);
        if prefix.starts_with('@') {
            return prefix.len() > 1;
        }
        let lowered = prefix.to_lowercase();
        known_field_keys.contains(&lowered.as_str())
    };
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut depth: usize = 0;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                // Escapes are kept as typed; the value's grammar reads them.
                current.push(c);
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            '"' => {
                in_quotes = !in_quotes;
                current.push(c);
            }
            '(' | '[' if !in_quotes => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' if !in_quotes => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ' ' if !in_quotes && depth == 0 => {
                if is_awaiting_value(&current) {
                    continue;
                }
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// A list's text cut at each separator - a `,`, or `OR` in any case between white space -
/// each run of white space read once (`splitOnListSeparators`).
pub fn split_on_list_separators(inner: &str) -> Vec<String> {
    let chars: Vec<char> = inner.chars().collect();
    let is_white_space = |at: usize| chars.get(at).is_some_and(|c| js::is_space(*c));
    let text = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let mut entries = Vec::new();
    let mut entry_start = 0;
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == ',' {
            entries.push(text(entry_start, index));
            index += 1;
            entry_start = index;
            continue;
        }
        if !is_white_space(index) {
            index += 1;
            continue;
        }
        let mut run_end = index;
        while is_white_space(run_end) {
            run_end += 1;
        }
        let is_or = matches!(chars.get(run_end), Some('O' | 'o'))
            && matches!(chars.get(run_end + 1), Some('R' | 'r'))
            && is_white_space(run_end + 2);
        if !is_or {
            index = run_end;
            continue;
        }
        let mut separator_end = run_end + 2;
        while is_white_space(separator_end) {
            separator_end += 1;
        }
        entries.push(text(entry_start, index));
        index = separator_end;
        entry_start = index;
    }
    entries.push(text(entry_start, chars.len()));
    entries
}

/// A list's entries, quotes stripped and escapes kept: whether an entry is a glob is read
/// per entry (`splitList`).
fn split_list(inner: &str) -> Vec<String> {
    split_on_list_separators(inner)
        .iter()
        .map(|entry| strip_quotes(js::trim(entry)).to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// What the value half of `key:value` means (`parseSearchValue`), negated for a leading `-`.
pub fn parse_search_value(raw_value: &str, negated: bool) -> SearchValuePredicate {
    let build =
        |operator: SearchValueOperator, value: String, values: Vec<String>| SearchValuePredicate {
            operator: if negated {
                operator.negated()
            } else {
                operator
            },
            value,
            values,
        };
    let trimmed = js::trim(raw_value);
    // `@k:*`: the key is there, with a value.
    if trimmed == "*" {
        return build(SearchValueOperator::Exists, String::new(), Vec::new());
    }
    let literal = |rest: &str| unescape_wildcards(strip_quotes(rest));
    if let Some(rest) = trimmed.strip_prefix('~') {
        return build(SearchValueOperator::Contains, literal(rest), Vec::new());
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        return build(SearchValueOperator::NotEquals, literal(rest), Vec::new());
    }
    for (prefix, operator) in [
        (">=", SearchValueOperator::GreaterThanOrEqual),
        ("<=", SearchValueOperator::LessThanOrEqual),
        (">", SearchValueOperator::GreaterThan),
        ("<", SearchValueOperator::LessThan),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return build(operator, strip_quotes(rest).to_string(), Vec::new());
        }
    }
    let is_bracketed_list = (trimmed.starts_with('(') && trimmed.ends_with(')'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));
    if is_bracketed_list && trimmed.len() >= 2 {
        let entries = split_list(&trimmed[1..trimmed.len() - 1]);
        // An empty list holds nothing back.
        let Some(first) = entries.first().cloned() else {
            return build(SearchValueOperator::Contains, String::new(), Vec::new());
        };
        // A plain list compiles to `IN (...)`; only one with a glob pays for the LIKEs.
        if entries.iter().any(|entry| has_wildcard(entry)) {
            return build(SearchValueOperator::Wildcard, first, entries);
        }
        let literals: Vec<String> = entries.iter().map(|e| unescape_wildcards(e)).collect();
        if literals.len() == 1 {
            return build(SearchValueOperator::Equals, literals[0].clone(), Vec::new());
        }
        return build(SearchValueOperator::In, literals[0].clone(), literals);
    }
    let unquoted = strip_quotes(trimmed);
    if has_wildcard(unquoted) {
        // The glob keeps its escapes: it is compiled from them.
        return build(
            SearchValueOperator::Wildcard,
            unquoted.to_string(),
            vec![unquoted.to_string()],
        );
    }
    build(
        SearchValueOperator::Equals,
        unescape_wildcards(unquoted),
        Vec::new(),
    )
}

/// Whether `key` may stand bare before `:value` as a field rather than be read as prose
/// (`BARE_FIELD_KEY_REGEX`, `^[A-Za-z_][A-Za-z0-9._\-/]*$`).
fn is_bare_field_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

/// A whole search read into tokens (`parseSearchQuery`), with no field aliases. `AND`,
/// `OR` and `NOT` alone are no tokens - every token must match - and words that are no
/// filter, side by side, are one free text token.
pub fn parse_search_query(raw: &str, known_field_keys: &[&str]) -> Vec<SearchToken> {
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut free_text: Vec<String> = Vec::new();
    let flush = |tokens: &mut Vec<SearchToken>, free_text: &mut Vec<String>| {
        if free_text.is_empty() {
            return;
        }
        let combined = free_text.join(" ");
        free_text.clear();
        tokens.push(SearchToken {
            token_type: SearchTokenType::FreeText,
            key: String::new(),
            predicate: SearchValuePredicate {
                operator: SearchValueOperator::Contains,
                value: combined.clone(),
                values: Vec::new(),
            },
            negated: false,
            raw: combined,
        });
    };
    for raw_token in tokenize_search_query(trimmed, known_field_keys) {
        if matches!(raw_token.as_str(), "AND" | "OR" | "NOT") {
            continue;
        }
        let mut working = raw_token.as_str();
        let mut negated = false;
        if working.len() > 1 {
            if let Some(rest) = working.strip_prefix('-') {
                negated = true;
                working = rest;
            }
        }
        let is_attribute = working.starts_with('@');
        if is_attribute {
            working = &working[1..];
        }
        // A quoted token is free text even with a colon in it.
        let colon = if working.starts_with('"') {
            None
        } else {
            working.find(':').filter(|at| *at > 0)
        };
        let Some(colon) = colon else {
            // `@key` with no value is no filter.
            if !is_attribute {
                free_text.push(unescape_wildcards(strip_quotes(working)));
            }
            continue;
        };
        let raw_key = &working[..colon];
        let raw_value = &working[colon + 1..];
        // `key:` with nothing after it: still being typed.
        if raw_value.is_empty() {
            continue;
        }
        // Prose with a colon in it stays prose: `12:30`, `https://example.com`.
        if !is_attribute && (!is_bare_field_key(raw_key) || raw_value.starts_with("//")) {
            free_text.push(unescape_wildcards(strip_quotes(&raw_token)));
            continue;
        }
        flush(&mut tokens, &mut free_text);
        tokens.push(SearchToken {
            token_type: if is_attribute {
                SearchTokenType::Attribute
            } else {
                SearchTokenType::Field
            },
            key: raw_key.to_string(),
            predicate: parse_search_value(raw_value, negated),
            negated,
            raw: raw_token.clone(),
        });
    }
    flush(&mut tokens, &mut free_text);
    tokens
}

/// `value` as a number when it is one (`/^-?\d+(\.\d+)?$/`, trimmed), else as typed
/// (`parseNumericOrString`).
fn numeric_or_string(value: &str) -> Value {
    let trimmed = js::trim(value);
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let is_numeric = is_digits(whole) && fraction.is_none_or(is_digits);
    if is_numeric {
        if let Ok(number) = trimmed.parse::<f64>() {
            if number.fract() == 0.0 && number.abs() < 9e15 {
                return json!(number as i64);
            }
            if let Some(number) = serde_json::Number::from_f64(number) {
                return Value::Number(number);
            }
        }
    }
    Value::String(value.to_string())
}

/// The predicate in the `{_type, value}` shape the analytics compiler reads
/// (`predicateToSerializedValue`); a bare string for equality, which keeps the map's fast
/// `attributes['k'] = 'v'` path.
pub fn predicate_to_wire_value(predicate: &SearchValuePredicate) -> Value {
    let typed = |type_name: &str, value: Value| json!({ "_type": type_name, "value": value });
    let globs = || {
        if predicate.values.is_empty() {
            vec![predicate.value.clone()]
        } else {
            predicate.values.clone()
        }
    };
    let value = || Value::String(predicate.value.clone());
    match predicate.operator {
        SearchValueOperator::Equals => value(),
        SearchValueOperator::NotEquals => typed("NotEqual", value()),
        SearchValueOperator::Contains => typed("Search", value()),
        SearchValueOperator::NotContains => typed("NotContains", value()),
        SearchValueOperator::StartsWith => typed("StartsWith", value()),
        SearchValueOperator::EndsWith => typed("EndsWith", value()),
        SearchValueOperator::Wildcard => typed("Wildcard", json!(globs())),
        SearchValueOperator::NotWildcard => typed("NotWildcard", json!(globs())),
        SearchValueOperator::GreaterThan => {
            typed("GreaterThan", numeric_or_string(&predicate.value))
        }
        SearchValueOperator::GreaterThanOrEqual => {
            typed("GreaterThanOrEqual", numeric_or_string(&predicate.value))
        }
        SearchValueOperator::LessThan => typed("LessThan", numeric_or_string(&predicate.value)),
        SearchValueOperator::LessThanOrEqual => {
            typed("LessThanOrEqual", numeric_or_string(&predicate.value))
        }
        SearchValueOperator::In => typed("Includes", json!(predicate.values)),
        SearchValueOperator::NotIn => typed("IncludesNone", json!(predicate.values)),
        SearchValueOperator::Exists => typed("NotNull", Value::Null),
        SearchValueOperator::NotExists => typed("IsNull", Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SearchValueOperator as Op;

    fn known() -> Vec<&'static str> {
        vec!["severity"]
    }

    #[test]
    fn a_search_is_split_at_spaces_outside_quotes_brackets_and_escapes() {
        let tokens = |raw: &str| tokenize_search_query(raw, &known());
        assert_eq!(tokens("a b c"), ["a", "b", "c"]);
        assert_eq!(tokens("a    b"), ["a", "b"]);
        assert_eq!(
            tokens("\"connection refused\" severity:error"),
            ["\"connection refused\"", "severity:error"]
        );
        assert_eq!(
            tokens("name:\"SELECT wp_options\""),
            ["name:\"SELECT wp_options\""]
        );
        assert_eq!(
            tokens("@http.method:(GET OR POST)"),
            ["@http.method:(GET OR POST)"]
        );
        // A space after an attribute's or a known field's colon is taken in; prose stays.
        assert_eq!(tokens("@http.method: GET"), ["@http.method:GET"]);
        assert_eq!(tokens("severity: error"), ["severity:error"]);
        assert_eq!(tokens("note: check"), ["note:", "check"]);
        assert_eq!(tokens("@k:a\\ b"), ["@k:a\\ b"]);
        assert_eq!(tokens("@k:\\\" b"), ["@k:\\\"", "b"]);
        assert!(tokens("").is_empty());
    }

    #[test]
    fn a_value_reads_as_the_explorer_reads_it() {
        let parsed = |raw: &str| parse_search_value(raw, false);
        let glob = parsed("a*");
        assert_eq!(
            (glob.operator, glob.values),
            (Op::Wildcard, vec!["a*".to_string()])
        );
        assert_eq!(parsed("*").operator, Op::Exists);
        let escaped = parsed("a\\*b");
        assert_eq!(
            (escaped.operator, escaped.value.as_str()),
            (Op::Equals, "a*b")
        );
        // Quotes keep spaces together, never a wildcard.
        assert_eq!(parsed("\"a b*\"").values, ["a b*"]);
        assert_eq!(parsed("~text").operator, Op::Contains);
        assert_eq!(parsed("!text").operator, Op::NotEquals);
        for (raw, operator) in [
            (">10", Op::GreaterThan),
            (">=10", Op::GreaterThanOrEqual),
            ("<10", Op::LessThan),
            ("<=10", Op::LessThanOrEqual),
        ] {
            assert_eq!(parsed(raw).operator, operator, "{raw}");
        }
        let any = parsed("(a OR b)");
        assert_eq!(
            (any.operator, any.values),
            (Op::In, vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(parsed("[a, b]").values, ["a", "b"]);
        let globs = parsed("(a* OR bravo)");
        assert_eq!(
            (globs.operator, globs.values),
            (Op::Wildcard, vec!["a*".to_string(), "bravo".to_string()])
        );
        assert_eq!(parsed("(only)").operator, Op::Equals);
        let empty = parsed("()");
        assert_eq!((empty.operator, empty.value.as_str()), (Op::Contains, ""));
        assert_eq!(parsed("abc").operator, Op::Equals);
    }

    #[test]
    fn a_leading_minus_turns_every_operator_around() {
        for (raw, operator) in [
            ("abc", Op::NotEquals),
            ("a*", Op::NotWildcard),
            ("~text", Op::NotContains),
            ("(a OR b)", Op::NotIn),
            ("*", Op::NotExists),
            (">10", Op::LessThanOrEqual),
            (">=10", Op::LessThan),
            ("<10", Op::GreaterThanOrEqual),
            ("<=10", Op::GreaterThan),
        ] {
            assert_eq!(parse_search_value(raw, true).operator, operator, "{raw}");
        }
    }

    #[test]
    fn a_search_is_read_into_tokens() {
        let parsed = |raw: &str| parse_search_query(raw, &known());
        let attribute = &parsed("@http.method:GET")[0];
        assert_eq!(
            (attribute.token_type, attribute.key.as_str()),
            (SearchTokenType::Attribute, "http.method")
        );
        assert_eq!(
            parsed("severity:error")[0].token_type,
            SearchTokenType::Field
        );
        let negated = &parsed("-@http.method:GET")[0];
        assert!(negated.negated);
        assert_eq!(negated.predicate.operator, Op::NotEquals);
        let free = parsed("connection refused");
        assert_eq!(free.len(), 1);
        assert_eq!(free[0].token_type, SearchTokenType::FreeText);
        assert_eq!(free[0].predicate.value, "connection refused");
        let values: Vec<String> = parsed("foo severity:error bar")
            .into_iter()
            .map(|token| token.predicate.value)
            .collect();
        assert_eq!(values, ["foo", "error", "bar"]);
        assert_eq!(
            parsed("\"foo:bar\"")[0].token_type,
            SearchTokenType::FreeText
        );
        assert_eq!(parsed("\"foo:bar\"")[0].predicate.value, "foo:bar");
        assert_eq!(parsed("a:1 AND b:2").len(), 2);
        assert!(parsed("severity:").is_empty());
        assert!(parsed("@http.method").is_empty());
        assert!(parsed("   ").is_empty());
        assert_eq!(parsed("-@k:a*")[0].raw, "-@k:a*");
        // Prose with a colon stays prose.
        assert_eq!(
            parsed("https://example.com")[0].token_type,
            SearchTokenType::FreeText
        );
        assert_eq!(parsed("12:30")[0].token_type, SearchTokenType::FreeText);
    }

    #[test]
    fn a_predicate_travels_in_the_analytics_wire_shape() {
        let wire =
            |raw: &str, negated: bool| predicate_to_wire_value(&parse_search_value(raw, negated));
        assert_eq!(wire("abc", false), json!("abc"));
        assert_eq!(
            wire("a*", false),
            json!({"_type": "Wildcard", "value": ["a*"]})
        );
        assert_eq!(
            wire("a*", true),
            json!({"_type": "NotWildcard", "value": ["a*"]})
        );
        assert_eq!(
            wire("(a* OR b)", false),
            json!({"_type": "Wildcard", "value": ["a*", "b"]})
        );
        assert_eq!(
            wire(">1000", false),
            json!({"_type": "GreaterThan", "value": 1000})
        );
        assert_eq!(
            wire(">=2.5", false),
            json!({"_type": "GreaterThanOrEqual", "value": 2.5})
        );
        assert_eq!(
            wire(">abc", false),
            json!({"_type": "GreaterThan", "value": "abc"})
        );
        assert_eq!(
            wire("[a, b]", true),
            json!({"_type": "IncludesNone", "value": ["a", "b"]})
        );
        assert_eq!(wire("*", false), json!({"_type": "NotNull", "value": null}));
        assert_eq!(wire("*", true), json!({"_type": "IsNull", "value": null}));
        assert_eq!(wire("~x", false), json!({"_type": "Search", "value": "x"}));
        assert_eq!(wire("x", true), json!({"_type": "NotEqual", "value": "x"}));
    }
}
